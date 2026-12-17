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

lint:
    cargo clippy
