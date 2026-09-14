# Builder: compiles the backend binary against the committed sqlx offline
# cache, so no live database is needed to build the image.
FROM rust:1.95-slim-bookworm AS builder
WORKDIR /app
ENV SQLX_OFFLINE=true

COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ src/
COPY migrations/ migrations/
COPY .sqlx/ .sqlx/

RUN cargo build --release --bin backend

# Runtime: debian-slim with only ca-certificates (Postgres TLS uses bundled
# webpki roots; this covers any future outbound HTTPS) and a non-root user.
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --system --no-create-home --shell /usr/sbin/nologin backend
COPY --from=builder /app/target/release/backend /usr/local/bin/backend

USER backend
# Fly expects the container to listen on 8080; the app's own PORT default is
# 3000, so it must be overridden here.
ENV PORT=8080
EXPOSE 8080

CMD ["/usr/local/bin/backend"]
