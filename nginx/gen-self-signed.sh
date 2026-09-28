#!/usr/bin/env bash
# Generate a self-signed TLS cert for local dev. Re-run anytime to rotate.
# Output: nginx/certs/server.crt + nginx/certs/server.key
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CERTS_DIR="${SCRIPT_DIR}/certs"

mkdir -p "${CERTS_DIR}"

openssl req -x509 -nodes -days 365 -newkey rsa:2048 \
    -keyout "${CERTS_DIR}/server.key" \
    -out    "${CERTS_DIR}/server.crt" \
    -subj "/C=CN/ST=Local/L=Local/O=StockPilot/CN=localhost" \
    2>&1 | sed 's/^/  [openssl] /'

echo "Cert: ${CERTS_DIR}/server.crt"
echo "Key:  ${CERTS_DIR}/server.key"
echo "Re-enable the HTTPS server block in nginx/nginx.conf to use them."
