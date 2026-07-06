/**
 * Media Worker — the sole read path to the private `geosocial-media` R2 bucket.
 * Every request must carry a valid `X-Media-Token` (a per-key capability the
 * backend mints); the Worker verifies it, then serves the object via the edge
 * cache. No valid token, no object.
 */

/// <reference types="@cloudflare/workers-types" />

export interface Env {
  MEDIA_BUCKET: R2Bucket;
  MEDIA_SIGNING_SECRET: string;
}

// Keys are unique per upload and post content is immutable, so a given key's
// bytes never change — the served artifact can be cached hard.
const IMMUTABLE_CACHE = "public, max-age=31536000, immutable";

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
    const key = url.pathname.replace(/^\/+/, "");
    if (key === "") {
      return new Response("not found", { status: 404 });
    }

    const token = request.headers.get("X-Media-Token");
    if (token === null) {
      return new Response("forbidden", { status: 403 });
    }

    // Fail closed: any verification failure (missing/malformed/expired/bad MAC)
    // yields 403 and never reaches the bucket.
    const ok = await verifyToken(env.MEDIA_SIGNING_SECRET, key, token);
    if (!ok) {
      return new Response("forbidden", { status: 403 });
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

    const headers = new Headers();
    object.writeHttpMetadata(headers);
    headers.set("etag", object.httpEtag);
    headers.set("Cache-Control", IMMUTABLE_CACHE);

    const response = new Response(object.body, { headers });
    ctx.waitUntil(cache.put(cacheKey, response.clone()));
    return response;
  },
};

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
