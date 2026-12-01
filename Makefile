COMPOSE := docker compose -f deploy/docker-compose.yml --project-directory deploy --env-file .env
.DEFAULT_GOAL := help
.PHONY: help dev up down logs fmt lint test web eval bench fixtures attack unseen

help: ## List targets
	@grep -E '^[a-z]+:.*##' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/' | sort

.env:
	cp .env.example .env

dev: ## Gateway on 127.0.0.1:18081 with fixtures, no Docker needed
	SUTRA_LISTEN=127.0.0.1:18081 cargo run -p sutra-gateway

web: ## Build the web app into web/dist
	cd web && trunk build --release

up: .env ## Build and start the whole stack on :8080
	$(COMPOSE) up -d --build

down: ## Stop the stack, keep data
	$(COMPOSE) --profile unseen down

logs: ## Follow the stack's logs
	$(COMPOSE) logs -f --tail 50

fmt: ## Format everything
	cargo fmt --all

lint: ## rustfmt check and clippy for backend and web
	cargo fmt --all --check
	cargo clippy --all-targets --locked -- -D warnings
	cargo clippy -p sutra-web --target wasm32-unknown-unknown --locked -- -D warnings

test: ## Run the tests
	cargo test --locked

eval: ## Score against LogHub (D11)
	cargo run --release -p sutra-cli -- eval

bench: ## Throughput against drain3 (D11)
	cargo run --release -p sutra-cli -- bench

fixtures: ## Record LLM fixtures in live mode (S1)
	@echo "not implemented yet (S1)"; exit 1

attack: .env ## SSH password spray, 30 s
	$(COMPOSE) --profile attack run --rm ssh-attacker

unseen: .env ## Start the unseen sources (S3)
	$(COMPOSE) --profile unseen up -d
