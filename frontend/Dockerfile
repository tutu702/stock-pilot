# Multi-stage build for the Stock Pilot frontend.
# Stage 1: install + build static assets.
# Stage 2: serve via nginx unit sharing the compose nginx (or nginx container).

FROM node:22-alpine AS builder
WORKDIR /app

# Cache layer
COPY package.json pnpm-lock.yaml* ./
RUN corepack enable && \
    if [ -f pnpm-lock.yaml ]; then \
      pnpm install --frozen-lockfile; \
    else \
      echo "No lockfile present — generating one" && \
      pnpm install --no-frozen-lockfile; \
    fi

COPY . .
RUN pnpm build

# ---- Runtime: nginx unit -------------------------------------------------
FROM nginx:1.27-alpine AS runtime
COPY --from=builder /app/dist /usr/share/nginx/html
COPY nginx-frontend.conf /etc/nginx/conf.d/default.conf
EXPOSE 80
HEALTHCHECK --interval=30s --timeout=3s CMD wget -qO- http://localhost/ >/dev/null || exit 1
