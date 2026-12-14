#!/usr/bin/env just --justfile

default:
    @just -l

[working-directory('frontend')]
release-frontend:
    bun install --frozen-lockfile
    bun run build

release-backend: release-frontend
    cargo b -r

build: release-frontend

lint:
    cargo clippy
