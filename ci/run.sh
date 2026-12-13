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
    if grep -Fq '"${VERSION}"' package.json; then
        cp package.json package.json.ci-backup
        trap 'mv package.json.ci-backup package.json' EXIT
        sed 's/"[$]{VERSION}"/"0.0.0"/' package.json.ci-backup > package.json
    fi
    if [ -f package-lock.json ]; then
        npm ci --include=dev --no-audit --no-fund
    else
        npm install --include=dev --no-audit --no-fund --no-package-lock
    fi
    npm test
)
cargo test --locked --manifest-path tools/sdk-tool/Cargo.toml
