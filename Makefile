# Stock Pilot — Makefile
# Run `make help` for the full list of targets.

SHELL := /bin/bash
.DEFAULT_GOAL := help

BACKEND_DIR := backend
FRONTEND_DIR := frontend

# ---- Help --------------------------------------------------------------------

.PHONY: help
help: ## Show this help
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z_-]+:.*?## / {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)

# ---- Dev (full stack via Docker) --------------------------------------------

.PHONY: dev
dev: ## Start the full dev stack via docker compose (PG + Redis + backend + frontend + nginx)
	docker compose up --build

.PHONY: dev-down
dev-down: ## Stop and remove all dev containers
	docker compose down

.PHONY: dev-reset
dev-reset: ## Nuke volumes + rebuild from scratch
	docker compose down -v
	docker compose up --build

# ---- Backend -----------------------------------------------------------------

.PHONY: backend-build
backend-build: ## Compile backend (debug)
	cd $(BACKEND_DIR) && cargo build

.PHONY: backend-run
backend-run: ## Run backend locally (requires PG + Redis running)
	cd $(BACKEND_DIR) && cargo run

.PHONY: backend-test
backend-test: ## Run backend tests
	cd $(BACKEND_DIR) && cargo test

.PHONY: backend-fmt
backend-fmt: ## Format + lint backend
	cd $(BACKEND_DIR) && cargo fmt && cargo clippy --all-targets -- -D warnings

# ---- Database schema --------------------------------------------------------
#
# Schema lives in backend/init_db.sql as a single bootstrap file. The
# backend applies it on boot in dev/test; use `make migrate` to apply
# it manually against any database (typically production, where boot-time
# auto-apply is disabled).

.PHONY: migrate
migrate: ## Apply init_db.sql against DATABASE_URL (idempotent: skips if `users` already exists)
	@if [ -z "$$DATABASE_URL" ]; then \
		echo "DATABASE_URL is not set; export it or source backend/.env"; exit 1; \
	fi
	@if psql "$$DATABASE_URL" -tAc "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='users')" | grep -q '^t$$'; then \
		echo "schema already applied — nothing to do"; \
	else \
		psql "$$DATABASE_URL" -v ON_ERROR_STOP=1 -f $(BACKEND_DIR)/init_db.sql; \
	fi

.PHONY: migrate-status
migrate-status: ## Show whether init_db.sql has been applied to DATABASE_URL
	@if [ -z "$$DATABASE_URL" ]; then \
		echo "DATABASE_URL is not set; export it or source backend/.env"; exit 1; \
	fi
	@psql "$$DATABASE_URL" -tAc "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='users')" \
		| awk '{ if ($$0 == "t") print "applied"; else print "not applied"; }'

# ---- Frontend ----------------------------------------------------------------

.PHONY: frontend-install
frontend-install: ## Install frontend dependencies
	cd $(FRONTEND_DIR) && pnpm install

.PHONY: frontend-run
frontend-run: ## Run frontend dev server (requires backend running)
	cd $(FRONTEND_DIR) && pnpm dev

.PHONY: frontend-build
frontend-build: ## Build frontend for production
	cd $(FRONTEND_DIR) && pnpm build

.PHONY: frontend-test
frontend-test: ## Run frontend tests
	cd $(FRONTEND_DIR) && pnpm test

.PHONY: frontend-lint
frontend-lint: ## Lint frontend
	cd $(FRONTEND_DIR) && pnpm lint

.PHONY: visual-baselines
visual-baselines: ## Regenerate Playwright visual baselines from Pen design
	cd $(FRONTEND_DIR) && pnpm visual:update

# ---- Misc --------------------------------------------------------------------

.PHONY: clean
clean: ## Remove build artifacts
	cd $(BACKEND_DIR) && cargo clean
	cd $(FRONTEND_DIR) && rm -rf dist node_modules
