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
if ! command -v node >/dev/null || ! command -v npm >/dev/null; then
    export PATH="/opt/homebrew/bin:$PATH"
fi
command -v node >/dev/null || { echo "Node.js is required on the CI runner" >&2; exit 1; }
command -v npm >/dev/null || { echo "npm is required on the CI runner" >&2; exit 1; }
(
    cd sdk/nodejs
    lockfile="../../ci/nodejs-package-lock.json"
    if [ ! -f "$lockfile" ]; then
        echo "Missing pinned Node.js lockfile: $lockfile" >&2
        exit 1
    fi
    cleanup_nodejs() {
        rm -f package-lock.json
        if [ -f package.json.ci-backup ]; then
            mv package.json.ci-backup package.json
        fi
    }
    trap cleanup_nodejs EXIT
    if grep -Fq '"${VERSION}"' package.json; then
        cp package.json package.json.ci-backup
        sed 's/"[$]{VERSION}"/"0.0.0"/' package.json.ci-backup > package.json
    fi
    cp "$lockfile" package-lock.json
    npm ci --include=dev --ignore-scripts --no-audit --no-fund
    npm test
)
cargo test --locked --manifest-path tools/sdk-tool/Cargo.toml
