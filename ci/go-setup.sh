# Sourced (". ci/go-setup.sh") by the ci job's before_script, so its exports reach the job script.
#
# The native Mac host carries no Go. This installs the sha256-pinned go.dev darwin-arm64 toolchain that
# go.mod names, and keeps every Go path inside this job's own slot:
#   $CI_PROJECT_DIR/.go/dl              the toolchain tarball (GitLab cache)
#   $CI_PROJECT_DIR/.go/mod             GOMODCACHE; its cache/download zips are the GitLab cache
#   $CI_BUILDS_DIR/go-tool              the unpacked toolchain
#   $CI_BUILDS_DIR/go-path, go-build    GOPATH and GOCACHE
# .go/ is gitignored and starts with a dot, so ./... never walks it.
#
# Mac slot sweep (infra 223324, 223352): Go writes its module cache read-only by default, and a read-only
# tree left in a slot flooded the next job's sweep with "Permission denied" up to the log cap. GOFLAGS
# (.gitlab-ci.yml) carries -modcacherw so the cache stays writable, and the after_script makes this slot's
# Go paths writable again. Nothing here touches another slot: that belongs to whatever job runs there.

case " ${GOFLAGS:-} " in
*" -modcacherw "*) ;;
*)
    echo "GOFLAGS lacks -modcacherw: go would leave a read-only module cache in this Mac slot and the next slot sweep floods Permission denied (infra 223324)"
    exit 1
    ;;
esac

go_sha256=e3a42e67a7a8acf450ebada2b074c7ca863000ca514907b7185b45e8f5cdff57
go_tgz="$CI_PROJECT_DIR/.go/dl/go1.26.11.darwin-arm64.tar.gz"
mkdir -p "$CI_PROJECT_DIR/.go/dl"
if ! echo "$go_sha256  $go_tgz" | shasum -a 256 -c - >/dev/null 2>&1; then
    curl -fsSL --retry 3 -o "$go_tgz" https://go.dev/dl/go1.26.11.darwin-arm64.tar.gz || exit 1
    echo "$go_sha256  $go_tgz" | shasum -a 256 -c - || exit 1
fi
rm -rf "$CI_BUILDS_DIR/go-tool"
mkdir -p "$CI_BUILDS_DIR/go-tool"
tar -C "$CI_BUILDS_DIR/go-tool" -xzf "$go_tgz" || exit 1

export PATH="$CI_BUILDS_DIR/go-tool/go/bin:$PATH" GOTOOLCHAIN=local
export GOPATH="$CI_BUILDS_DIR/go-path" GOCACHE="$CI_BUILDS_DIR/go-build"
export GOMODCACHE="$CI_PROJECT_DIR/.go/mod"
go version || exit 1
