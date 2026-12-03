FROM node:22-bookworm-slim AS admin-build
WORKDIR /app/admin
COPY admin/package.json admin/package-lock.json ./
RUN npm ci
COPY admin/ ./
COPY assets/ /app/assets/
RUN npm run build

# The signed Linux releases use musl and include their matching admin UI.
FROM rust:1.91-alpine AS backend-build
WORKDIR /app
RUN apk add --no-cache build-base cmake git perl
COPY Cargo.toml Cargo.lock build.rs release.config.json ./
COPY .env.example ./
COPY src ./src
COPY migrations ./migrations
COPY --from=admin-build /app/admin/dist ./admin/dist
ARG AI_GATEWAY_RELEASE_VERSION
RUN cargo build --locked --release --features embedded-admin --bin ai-gateway --bin purge_previews

FROM postgres:17-bookworm AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=backend-build /app/target/release/ai-gateway /app/ai-gateway
COPY --from=backend-build /app/target/release/purge_previews /app/purge_previews
COPY docker/entrypoint.sh /app/entrypoint.sh
COPY docker/postgresql.conf /etc/postgresql/postgresql.conf

RUN chmod +x /app/entrypoint.sh

ENV APP_HOST=0.0.0.0

WORKDIR /var/lib/ai-gateway
VOLUME ["/var/lib/ai-gateway"]

EXPOSE 8080

ENTRYPOINT ["/app/entrypoint.sh"]
