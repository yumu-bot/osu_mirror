#!/usr/bin/env just --justfile

default:
    @just -l

[working-directory('frontend')]
release-frontend:
    bun install --frozen-lockfile
    bun run build

release-backend:
    cargo b -r --features mimalloc

build: release-frontend release-backend

[working-directory('frontend')]
fmt-frontend:
    bun fmt

fmt: fmt-frontend
    cargo fmt

[working-directory('frontend')]
lint-frontend:
    bun run check

lint-backend:
    cargo clippy

lint:
    #!/usr/bin/env bash
    status=0
    just lint-frontend || status=1
    just lint-backend || status=1
    exit $status
