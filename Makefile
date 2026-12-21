PACK            := busbar
ORG             := getbusbar
PROJECT         := github.com/$(ORG)/pulumi-$(PACK)
PROVIDER        := pulumi-resource-$(PACK)
TFGEN           := pulumi-tfgen-$(PACK)

VERSION         ?= 0.0.1

PROVIDER_PATH   := provider
SCHEMA_PATH     := $(PROVIDER_PATH)/cmd/$(PROVIDER)/schema.json
SCHEMA_EMBED    := $(PROVIDER_PATH)/cmd/$(PROVIDER)/schema-embed.json

# Repository-local tools: an installed dev plugin on PATH would shadow released plugins.
BIN             := $(CURDIR)/bin

# Generation checks, SDK post-processing and release steps (std-only Rust).
SDK_TOOL        := cargo run --quiet --locked --manifest-path tools/sdk-tool/Cargo.toml --

LDFLAGS         := -X $(PROJECT)/provider/pkg/version.Version=$(VERSION)

.PHONY: default ensure tfgen provider build_sdks build_nodejs build_python build_go \
        build clean lint schema drift help check_pulumi

default: build

# ---------------------------------------------------------------------------
# Build the tfgen and provider binaries.
# ---------------------------------------------------------------------------

tfgen:: ## Build the pulumi-tfgen-busbar binary
	cd "$(PROVIDER_PATH)" && go build -o "$(BIN)/$(TFGEN)" -ldflags "$(LDFLAGS)" "./cmd/$(TFGEN)"

check_pulumi:: ## Check the pinned Pulumi CLI before generating files
	$(SDK_TOOL) check-pulumi

schema:: check_pulumi tfgen ## Generate the Pulumi Package Schema (schema.json)
	"$(BIN)/$(TFGEN)" schema --out "$(PROVIDER_PATH)/cmd/$(PROVIDER)"
	cp "$(SCHEMA_PATH)" "$(SCHEMA_EMBED)"

provider:: schema ## Build the pulumi-resource-busbar plugin binary (embeds the schema)
	cd "$(PROVIDER_PATH)" && go build -o "$(BIN)/$(PROVIDER)" -ldflags "$(LDFLAGS)" "./cmd/$(PROVIDER)"

# ---------------------------------------------------------------------------
# Generate SDKs from the schema.
# ---------------------------------------------------------------------------

build_sdks:: build_nodejs build_python build_go ## Generate all language SDKs

build_nodejs:: schema ## Generate the TypeScript/JavaScript SDK
	@set -e; \
	lockfile=""; \
	if [ -f sdk/nodejs/package-lock.json ]; then \
		lockfile="$$(mktemp)"; \
		trap '[ -n "$$lockfile" ] && rm -f "$$lockfile"' EXIT; \
		cp sdk/nodejs/package-lock.json "$$lockfile"; \
	fi; \
	"$(BIN)/$(TFGEN)" nodejs --out sdk/nodejs; \
	if [ -n "$$lockfile" ]; then \
		cp "$$lockfile" sdk/nodejs/package-lock.json; \
	fi
	$(SDK_TOOL) prepare-nodejs sdk/nodejs

build_python:: schema ## Generate the Python SDK
	"$(BIN)/$(TFGEN)" python --out sdk/python
	$(SDK_TOOL) prepare-python sdk/python

build_go:: schema ## Generate the Go SDK
	"$(BIN)/$(TFGEN)" go --out sdk/go
	$(SDK_TOOL) prepare-go sdk/go

# ---------------------------------------------------------------------------
# Housekeeping.
# ---------------------------------------------------------------------------

ensure:: ## Download Go module dependencies
	cd "$(PROVIDER_PATH)" && go mod download
	cd "$(PROVIDER_PATH)/shim" && go mod download
	cd sdk && go mod download

lint:: ## Vet the provider module
	cd "$(PROVIDER_PATH)" && go vet ./...

drift:: build ## Regenerate everything and fail if the tree changed
	git diff --exit-code
	@drift_status="$$(git status --porcelain --untracked-files=normal)" || exit 1; if [ -n "$$drift_status" ]; then printf '%s\n' "$$drift_status"; exit 1; fi

build:: provider build_sdks ## Alias: build provider + all SDKs

clean:: ## Remove generated schema artifacts and local binaries
	rm -f "$(SCHEMA_PATH)"
	rm -rf "$(BIN)"

help:: ## Show this help
	@grep -hE '^[a-zA-Z_-]+::?.*?## .*$$' "$(firstword $(MAKEFILE_LIST))" | \
	  awk 'BEGIN {FS = ":.*?## "}; {printf "\033[36m%-16s\033[0m %s\n", $$1, $$2}'
