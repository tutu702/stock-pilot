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
# ★ python3 + polars —— the .py strategy carrier is evaluated by the Python
#   runtime (方案 §7.9). The runtime is spawned as a subprocess, so the
#   interpreter has to live in this image.
COPY strategy_runtime/requirements.txt /tmp/requirements.txt
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 tini python3 python3-pip \
 && rm -rf /var/lib/apt/lists/* \
 && pip3 install --no-cache-dir --break-system-packages -r /tmp/requirements.txt \
 && rm -f /tmp/requirements.txt
WORKDIR /app
COPY --from=builder /app/target/release/stock-pilot /usr/local/bin/stock-pilot
COPY --from=builder /app/init_db.sql /app/init_db.sql
COPY strategy_runtime ./strategy_runtime
# The **builtin** assets live on disk: the .py strategy carriers
# (data/strategies) and the builtin signals (data/signals/builtin).
# They have to ship with the image -- otherwise the container starts with
# an empty registry and an empty signal library.
COPY data ./data

ENV APP_ENV=production
ENV RUST_LOG=info
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["stock-pilot"]
