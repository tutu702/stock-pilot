# Multi-stage build for the Stock Pilot backend.
# Final image is ~150 MB (distroless-style runtime).

FROM rust:1.82-slim AS builder
WORKDIR /app

# Cache layer: only Cargo manifest.
COPY Cargo.toml ./
RUN mkdir -p src && echo 'fn main() { println!("placeholder"); }' > src/main.rs \
 && echo '' > src/lib.rs \
 && cargo build --release \
 && rm -rf src

# Real build.
COPY src ./src
COPY init_db.sql ./init_db.sql
RUN touch src/main.rs src/lib.rs && cargo build --release

# ---- Runtime image ----
FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 tini \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/stock-pilot /usr/local/bin/stock-pilot
COPY --from=builder /app/init_db.sql /app/init_db.sql

ENV APP_ENV=production
ENV RUST_LOG=info
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["stock-pilot"]
