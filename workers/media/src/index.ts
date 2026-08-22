/**
 * Media Worker — the sole read path to the private `geosocial-media` R2 bucket.
 * Every request must carry a valid `X-Media-Token` (a per-key capability the
 * backend mints); the Worker verifies it, then serves the object via the edge
 * cache. No valid token, no object.
 *
 * Two branches, both gated on the same token check against the bare key:
 *   `/<key>`            — the raw object, unchanged.
 *   `/v/<variant>/<key>` — a transform from the fixed `VARIANTS` table, built
 *                          via the Images binding. Naming a variant is the
 *                          only transform surface clients get; there is no
 *                          arbitrary-parameter path.
 */

/// <reference types="@cloudflare/workers-types" />

export interface Env {
  MEDIA_BUCKET: R2Bucket;
  MEDIA_SIGNING_SECRET: string;
  IMAGES: ImagesBinding;
}

// Keys are unique per upload and post content is immutable, so a given key's
// bytes never change — the served artifact (raw or transformed) can be
// cached hard.
const IMMUTABLE_CACHE = "public, max-age=31536000, immutable";

type VariantName = "thumb" | "grid" | "avatar-thumb" | "avatar-full";

/**
 * The entire transform vocabulary: wire name → the exact params applied for
 * it. This table *is* the transform set — clients name a variant, never a
 * parameter, so no request can produce a transform outside this list.
 */
const VARIANTS: Record<VariantName, ImageTransform> = {
  thumb: { width: 256, height: 256, fit: "cover" },
  grid: { width: 1024, height: 1024, fit: "scale-down" },
  "avatar-thumb": { width: 128, height: 128, fit: "cover" },
  "avatar-full": { width: 512, height: 512, fit: "cover" },
};

export default {
  async fetch(
    request: Request,
    env: Env,
    ctx: ExecutionContext,
  ): Promise<Response> {
    if (request.method !== "GET") {
      return new Response("method not allowed", { status: 405 });
    }

    const url = new URL(request.url);
    const path = url.pathname.replace(/^\/+/, "");
    if (path === "") {
      return new Response("not found", { status: 404 });
    }

    // `v/<variant>/<key>` routes to the transform branch; the key itself may
    // contain slashes, so only the variant segment is fixed-width.
    const variantMatch = path.match(/^v\/([^/]+)\/(.+)$/);
    if (variantMatch !== null) {
      const [, name, key] = variantMatch;
      if (!Object.hasOwn(VARIANTS, name)) {
        return new Response("not found", { status: 404 });
      }
      return handleVariant(request, env, ctx, url, name as VariantName, key);
    }

    return handleRaw(request, env, ctx, url, path);
  },
};

/** Raw branch: serves the bucket object at `key` unmodified, edge-cached. */
async function handleRaw(
  request: Request,
  env: Env,
  ctx: ExecutionContext,
  url: URL,
  key: string,
): Promise<Response> {
  const authFailure = await checkToken(request, env, key);
  if (authFailure !== null) {
    return authFailure;
  }

  // The token rides a header, not the URL, so the URL alone is a clean cache
  // key — one cached artifact per key, regardless of which token fetched it.
  const cache = caches.default;
  const cacheKey = new Request(url.toString(), { method: "GET" });

  const cached = await cache.match(cacheKey);
  if (cached !== undefined) {
    return cached;
  }

  const object = await env.MEDIA_BUCKET.get(key);
  if (object === null) {
    return new Response("not found", { status: 404 });
  }

  const response = rawResponse(object);
  ctx.waitUntil(cache.put(cacheKey, response.clone()));
  return response;
}

/**
 * Transform branch: serves `key` resized per `name`'s entry in `VARIANTS`,
 * negotiated to the best format the client accepts. Falls back to the raw
 * object (tagged, uncached) if the transform errors at runtime.
 */
async function handleVariant(
  request: Request,
  env: Env,
  ctx: ExecutionContext,
  url: URL,
  name: VariantName,
  key: string,
): Promise<Response> {
  const authFailure = await checkToken(request, env, key);
  if (authFailure !== null) {
    return authFailure;
  }

  const cls = formatClass(request.headers.get("Accept"));

  // The format class (not yet a concrete MIME type — that needs the source
  // object's own content type, known only after the R2 read below) must be
  // part of the cache key, or an AVIF response could be served to a client
  // that only accepts WebP.
  const cache = caches.default;
  const cacheUrl = new URL(url);
  cacheUrl.searchParams.set("f", cls);
  const cacheKey = new Request(cacheUrl.toString(), { method: "GET" });

  const cached = await cache.match(cacheKey);
  if (cached !== undefined) {
    return cached;
  }

  const object = await env.MEDIA_BUCKET.get(key);
  if (object === null) {
    return new Response("not found", { status: 404 });
  }

  let response: Response;
  try {
    response = await transformedResponse(env, object, VARIANTS[name], cls);
  } catch {
    // A full-size image beats an error page. Not cached: a transient binding
    // hiccup shouldn't pin every future request for this variant to the raw
    // fallback, since a real cache hit would otherwise stand for a year.
    return fallbackRawResponse(env, key);
  }

  ctx.waitUntil(cache.put(cacheKey, response.clone()));
  return response;
}

/**
 * Verifies the request's token against `key`. Returns the response to send
 * on failure, or `null` to proceed — fail-closed, and run before any bucket
 * or transform work so a bad token costs nothing.
 */
async function checkToken(
  request: Request,
  env: Env,
  key: string,
): Promise<Response | null> {
  const token = request.headers.get("X-Media-Token");
  if (token === null) {
    return new Response("forbidden", { status: 403 });
  }

  const ok = await verifyToken(env.MEDIA_SIGNING_SECRET, key, token);
  if (!ok) {
    return new Response("forbidden", { status: 403 });
  }

  return null;
}

/** Common headers for serving an R2 object's bytes as-is. */
function objectHeaders(object: R2ObjectBody): Headers {
  const headers = new Headers();
  object.writeHttpMetadata(headers);
  headers.set("etag", object.httpEtag);
  headers.set("Cache-Control", IMMUTABLE_CACHE);
  return headers;
}

function rawResponse(object: R2ObjectBody): Response {
  return new Response(object.body, { headers: objectHeaders(object) });
}

/**
 * Re-reads `key` fresh and serves it unmodified. Used only when a transform
 * has already failed, so the object's body (already handed to the Images
 * binding) can't be reused — a second R2 read is the simplest way to get an
 * unconsumed stream back.
 */
async function fallbackRawResponse(env: Env, key: string): Promise<Response> {
  const object = await env.MEDIA_BUCKET.get(key);
  if (object === null) {
    return new Response("not found", { status: 404 });
  }
  const headers = objectHeaders(object);
  headers.set("X-Media-Transform", "fallback-raw");
  return new Response(object.body, { headers });
}

type FormatClass = "avif" | "webp" | "orig";

const SUPPORTED_OUTPUT_FORMATS = new Set<string>([
  "image/jpeg",
  "image/png",
  "image/gif",
  "image/webp",
  "image/avif",
]);

/**
 * Picks the best format family the client accepts: AVIF, then WebP, then a
 * passthrough of the source's own format. This is only a *class* — resolving
 * it to a concrete MIME type needs the source object's content type, which
 * isn't known until after the cache-key lookup — but it's what the cache key
 * carries, via `Vary: Accept`'s worker-side equivalent.
 */
function formatClass(accept: string | null): FormatClass {
  if (accept !== null) {
    if (accept.includes("image/avif")) {
      return "avif";
    }
    if (accept.includes("image/webp")) {
      return "webp";
    }
  }
  return "orig";
}

/** Resolves a format class to the concrete MIME type `.output()` needs. */
function resolveOutputFormat(
  cls: FormatClass,
  sourceContentType: string | undefined,
): ImageOutputOptions["format"] {
  if (cls === "avif") {
    return "image/avif";
  }
  if (cls === "webp") {
    return "image/webp";
  }
  if (sourceContentType !== undefined && SUPPORTED_OUTPUT_FORMATS.has(sourceContentType)) {
    return sourceContentType as ImageOutputOptions["format"];
  }
  return "image/jpeg";
}

/** Runs `transform` over `object`'s bytes via the Images binding. */
async function transformedResponse(
  env: Env,
  object: R2ObjectBody,
  transform: ImageTransform,
  cls: FormatClass,
): Promise<Response> {
  const format = resolveOutputFormat(cls, object.httpMetadata?.contentType);
  const result = await env.IMAGES.input(object.body)
    .transform(transform)
    .output({ format });

  const transformed = result.response();
  const headers = new Headers(transformed.headers);
  headers.set("Cache-Control", IMMUTABLE_CACHE);
  headers.set("Vary", "Accept");
  return new Response(transformed.body, {
    status: transformed.status,
    headers,
  });
}

/**
 * Verify a media capability token for `key`. Mirror of the Rust minter
 * (`src/media/token.rs`): the token is `"{expiry_unix}.{mac}"`, where
 * `mac = base64url-nopad(HMAC-SHA256(secret, "{key}:{expiry}"))`.
 * Verification is constant-time and fail-secure.
 */
async function verifyToken(
  secret: string,
  key: string,
  token: string,
): Promise<boolean> {
  const parts = token.split(".");
  if (parts.length !== 2) {
    return false;
  }

  const expiryStr = parts[0];
  const mac = parts[1];

  const expiry = parseInt(expiryStr, 10);
  if (Number.isNaN(expiry)) {
    return false;
  }

  const now = Math.floor(Date.now() / 1000);
  if (now > expiry) {
    return false;
  }

  const enc = new TextEncoder();
  const cryptoKey = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await crypto.subtle.sign(
    "HMAC",
    cryptoKey,
    enc.encode(`${key}:${expiry}`),
  );

  return timingSafeEqual(mac, base64Url(sig));
}

/** base64url, unpadded — matches the Rust minter's `URL_SAFE_NO_PAD`. */
function base64Url(buf: ArrayBuffer): string {
  return btoa(String.fromCharCode(...new Uint8Array(buf)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

/**
 * Compare equal-length strings in time independent of where they first differ,
 * so response timing can't leak the correct MAC byte-by-byte. Length isn't
 * secret, so the early length check is fine.
 */
function timingSafeEqual(a: string, b: string): boolean {
  if (a.length !== b.length) {
    return false;
  }
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}
