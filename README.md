# Pulumi Busbar Provider

A [Pulumi](https://www.pulumi.com) provider for [Busbar](https://getbusbar.com), the
LLM gateway. It manages Busbar resources through the gateway's admin API and is a
**bridge** of the upstream [`GetBusbar/terraform-provider-busbar`](https://github.com/GetBusbar/terraform-provider-busbar)
(a Terraform Plugin Framework provider, Terraform protocol 6), built with
[`pulumi-terraform-bridge`](https://github.com/pulumi/pulumi-terraform-bridge).

- **Pulumi package name:** `busbar`
- **Plugin / registry reference:** `getbusbar/busbar`
- **npm package:** `@getbusbar/pulumi-busbar`
- **PyPI package:** `pulumi_busbar`
- **Go module:** `github.com/getbusbar/pulumi-busbar/sdk`
- **Go package:** `github.com/getbusbar/pulumi-busbar/sdk/go/busbar`

## Installing

### Plugin

```bash
pulumi plugin install resource busbar --server github://api.github.com/getbusbar
```

### TypeScript / JavaScript

```bash
npm install @getbusbar/pulumi-busbar
```

### Python

```bash
pip install pulumi_busbar
```

### Go

```bash
go get github.com/getbusbar/pulumi-busbar/sdk/go/busbar
```

## Configuration

The provider reads the same settings as the upstream Terraform provider. Set them
with `pulumi config set busbar:<key>` for non-secret settings or use the
environment variables below. For secret stack settings, run these commands and
enter each value at the prompt:

```bash
pulumi config set --secret busbar:token
pulumi config set --secret busbar:clientKeyPem
```

| Config key        | Env var               | Description                                              |
| ----------------- | --------------------- | -------------------------------------------------------- |
| `busbar:endpoint` | `BUSBAR_ENDPOINT`     | Admin listener URL, e.g. `https://busbar-admin:8081`.    |
| `busbar:token`    | `BUSBAR_ADMIN_TOKEN`  | Operator admin token (sent as `Authorization: Bearer`; secret).  |
| `busbar:clientCertPem` |                  | PEM client certificate for mTLS.                         |
| `busbar:clientKeyPem`  |                  | PEM private key for the client certificate (secret).     |
| `busbar:caCertPem`     |                  | PEM CA certificate to trust a private admin server.      |
| `busbar:insecure`      |                  | Skip TLS verification (development only).                |

## Resources & functions

| Terraform type       | Pulumi token                     |
| -------------------- | -------------------------------- |
| `busbar_virtual_key` | `busbar:index/virtualKey:VirtualKey`        |
| `busbar_hook`        | `busbar:index/hook:Hook`              |
| `busbar_config`      | `busbar:index/config:Config`            |
| `busbar_info` (data) | `busbar:index/getInfo:getInfo` (function)|

## Example (TypeScript)

```ts
import * as busbar from "@getbusbar/pulumi-busbar";

const info = busbar.getInfo();

const key = new busbar.VirtualKey("primary", {
    // ...inputs matching the busbar_virtual_key schema...
});
```

## Building from source

This repository bridges the published upstream Terraform provider version pinned
in `provider/go.mod` and `provider/shim/go.mod`. Only the re-export shim uses a
local `replace` directive. The upstream provider's implementation lives in an
`internal/` package, so a small re-export shim
(`provider/shim/busbarshim`) whose import path descends from the upstream module
root is used to expose `provider.New` to the bridge.

Generation requires Go 1.26, a Rust toolchain (cargo), and the Pulumi CLI version
pinned by `github.com/pulumi/pulumi/pkg/v3` in `provider/go.mod`. Run
`cargo run --locked --manifest-path tools/sdk-tool/Cargo.toml -- check-pulumi --required-version`
to print the required CLI version. The bridge delegates SDK generation to this
external CLI; Make checks its version before writing generated files.
Post-processing (`sdk-tool prepare-go|prepare-nodejs|prepare-python`, from the
std-only Rust crate in `tools/sdk-tool`) preserves SDK secret accessors, caller-owned constructor arguments, configuration
type stubs, and package layout after regeneration, and fails if the generated code
no longer matches what it rewrites.

```bash
make provider      # build tfgen, generate schema.json, build the plugin binary into ./bin
make build_sdks    # generate the nodejs, python, and go SDKs
make drift         # regenerate everything and fail if the tree is dirty
```

## Releases

GitLab runs validation on supported version tags. Maintainers publish the provider
and SDKs manually from a checkout of the stable `v0.x.y` or `v1.x.y` root tag.
Run `sdk-tool release` from the tagged commit. Have one maintainer manage the
GitHub draft and its assets until publication is complete:

```bash
make build VERSION="$VERSION"
release() { cargo run --quiet --locked --manifest-path tools/sdk-tool/Cargo.toml -- release "$@"; }
release prepare "$VERSION"           # stamp SDK versions
release archives "$VERSION"          # cross-compile into dist/provider
release publish-sdk "$VERSION" --github-repo GetBusbar/pulumi-busbar      # sdk/vVERSION Go module tag
release publish-provider "$VERSION" --github-repo GetBusbar/pulumi-busbar
```

`publish-sdk` and `publish-provider` use `--github-repo OWNER/REPO` to select
the GitHub publishing destination from a GitLab checkout. Without the option,
they use the repository identified by `origin`. The selected GitHub repository
must already have the root tag with the same object ID as the local tag.

The archives cover Linux, macOS, and Windows on amd64 and arm64 and use Pulumi's
`pulumi-resource-busbar-vVERSION-OS-ARCH.tar.gz` naming, with a `SHA256SUMS`
file. The Windows archive contains the `.exe` binary. Use a dedicated
archive destination for each version. Replacing an existing archive set
requires a filesystem that supports atomic directory exchange on macOS or Linux.

The Go module lives in `sdk/`, so `publish-sdk` pushes `sdk/vVERSION` pointing
to a commit of the generated SDK descended from the root release tag.
The root tag is never moved. Matching SDK tags and provider assets can be reused
on retries; conflicting existing tags or assets fail without replacement.
On a draft, retrying replaces incomplete `starter` assets after checking the
completed assets. Keep the archive files intact during publication. The
archive builder can regenerate the set while publication uses its staged snapshot.
A v2 release requires migrating `sdk/go.mod` and imports to a `/v2` module path
before extending the release version check. Prereleases are not published.
The npm and PyPI packages are built and published separately from the same
tag checkout after `publish-sdk`. They package whatever is in `sdk/nodejs` and
`sdk/python`, including ignored files, so check `git status --ignored sdk` first
and publish only the files built for this version:

```bash
(cd sdk/nodejs && npm install && npm pack && npm publish "./getbusbar-pulumi-busbar-$VERSION.tgz" --access public)
(cd sdk/python && rm -rf dist build pulumi_busbar.egg-info && python -m build && twine upload dist/*)
```

## Differences from 1.5.5

Config apply documents are treated as Pulumi secrets, including resource outputs,
because the boot-file payload can contain inline provider credentials. The JSON
sent to the admin API is unchanged. Token and client-private-key config accessors
also return secret Pulumi outputs, including the environment-token fallback.
Pass these outputs directly to resource inputs; use `apply`/`ApplyT` when deriving
values instead of treating them as plain strings. This keeps derived stack outputs
encrypted.

## License

Apache-2.0. See [LICENSE](./LICENSE). The upstream Terraform provider is
distributed under Apache-2.0.
