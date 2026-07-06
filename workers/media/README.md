# media worker

Serves objects from the private `geosocial-media` R2 bucket, gated by a per-key
capability token the backend mints. The bucket is not publicly readable; this
Worker is the only read path.

## How access works
- Client fetches `https://<media-domain>/<key>` with an `X-Media-Token` header.
- The Worker verifies the token (HMAC-SHA256 over `"{key}:{expiry}"`, shared
  secret with the backend) and only then serves from its R2 binding, via the
  edge cache.
- Token format and the signing contract live in the backend's
  `src/media/token.rs` module docs. The two implementations must agree
  byte-for-byte; cross-check against the backend's pinned test vector.

## Setup
    npm install

Generate the shared secret once (same value the backend uses):
    openssl rand -base64 32

Local dev: copy `.dev.vars.example` to `.dev.vars` and paste that secret in.
    npm run dev

## Deploy
    wrangler secret put MEDIA_SIGNING_SECRET   # paste the same secret
    npm run deploy

Then attach the media custom domain / route in the Cloudflare dashboard (or via
`routes` in wrangler.toml once the zone is known).
