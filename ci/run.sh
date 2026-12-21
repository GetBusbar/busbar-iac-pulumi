#!/bin/sh
set -eu

(
    cd provider
    go build ./...
    go vet ./...
    go test -timeout 20m ./...
)
(
    cd provider/shim
    go build ./...
    go vet ./...
    go test -timeout 20m ./...
)
(
    cd sdk
    go build ./...
    go vet ./...
    go test -timeout 20m ./...
)
command -v node >/dev/null || { echo "Node.js is required on the CI runner" >&2; exit 1; }
command -v npm >/dev/null || { echo "npm is required on the CI runner" >&2; exit 1; }
(
    cd sdk/nodejs
    if [ ! -f package-lock.json ]; then
        echo "Missing pinned Node.js lockfile: sdk/nodejs/package-lock.json" >&2
        exit 1
    fi
    npm ci --include=dev --ignore-scripts --no-audit --no-fund
    npm test
)
cargo test --locked --manifest-path tools/sdk-tool/Cargo.toml
# Regenerate with the pinned Pulumi CLI (ci/go-setup.sh) and fail on any difference.
make drift
