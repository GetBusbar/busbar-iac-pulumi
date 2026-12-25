# busbar-iac-pulumi

A [Pulumi](https://www.pulumi.com) provider that manages [Busbar](https://github.com/GetBusbar/busbar) 1.6.0 resources through the gateway's admin API. It is a standalone infrastructure-as-code tool, not part of the default Busbar 1.6.0 distribution. It bridges the upstream [`GetBusbar/terraform-provider-busbar`](https://github.com/GetBusbar/terraform-provider-busbar), a Terraform Plugin Framework provider that uses Terraform protocol 6, by using [`pulumi-terraform-bridge`](https://github.com/pulumi/pulumi-terraform-bridge).

| | |
| --- | --- |
| **Kind** | Pulumi resource provider (IaC tool) |
| **Pulumi package** | `busbar` |
| **Plugin / registry reference** | `getbusbar/busbar` |
| **npm package** | `@getbusbar/pulumi-busbar` |
| **PyPI package** | `pulumi_busbar` |
| **Go module** | `github.com/getbusbar/pulumi-busbar/sdk` |
| **Go package** | `github.com/getbusbar/pulumi-busbar/sdk/go/busbar` |
| **Busbar** | 1.6.0 (admin API) |
| **License** | `Apache-2.0` |

[Busbar](https://github.com/GetBusbar/busbar) · [Plugin Guide](https://github.com/GetBusbar/busbar/blob/main/docs/plugins.md) · [Provider docs](provider/docs/info.md) · [Security](SECURITY.md)

## Installing

### Plugin

```bash
pulumi plugin install resource busbar v0.2.0 --server github://api.github.com/getbusbar
```

(For Busbar 1.5.5, install `v0.1.4`; Busbar 1.6.0 requires `v0.2.0+` once released.)

### TypeScript / JavaScript

The `@getbusbar/pulumi-busbar` package is generated in [`sdk/nodejs/`](sdk/nodejs/) and is not yet published to npm. Build it from a local checkout at the release tag, matching the plugin version, then install the packed tarball (a folder install skips the TypeScript build):

```bash
make build_nodejs VERSION=0.2.0
(cd sdk/nodejs && npm ci && npm pack)
npm install /path/to/checkout/sdk/nodejs/getbusbar-pulumi-busbar-0.2.0.tgz  # in your project
```

### Python

The `pulumi_busbar` package is generated in [`sdk/python/`](sdk/python/) and is not yet published to PyPI. Build it from a local checkout at the release tag, matching the plugin version, then install it:

```bash
make build_python VERSION=0.2.0
pip install /path/to/checkout/sdk/python  # in your project's environment
```

### Go

```bash
go get github.com/getbusbar/pulumi-busbar/sdk/go/busbar
```

## Configuration

The provider uses the same settings as the upstream Terraform provider. Set non-secret settings with `pulumi config set busbar:<key>`, or use the environment variables below. To set a secret, run its command and enter the value at the prompt:

```bash
pulumi config set --secret busbar:token
pulumi config set --secret busbar:clientKeyPem
```

| Config key             | Env var              | Description                                                      |
| ---------------------- | -------------------- | ---------------------------------------------------------------- |
| `busbar:endpoint`      | `BUSBAR_ENDPOINT`    | Admin listener URL, for example `https://busbar-admin:8081`.     |
| `busbar:token`         | `BUSBAR_ADMIN_TOKEN` | Operator admin token, sent as `Authorization: Bearer` (secret). |
| `busbar:clientCertPem` |                      | PEM client certificate for mTLS.                                 |
| `busbar:clientKeyPem`  |                      | PEM private key for the client certificate (secret).            |
| `busbar:caCertPem`     |                      | PEM CA certificate that trusts a private admin server.           |
| `busbar:insecure`      |                      | Skips TLS verification. Use only in development.                 |

## Resources and functions

| Terraform type       | Pulumi token                               |
| -------------------- | ------------------------------------------ |
| `busbar_virtual_key` | `busbar:index/virtualKey:VirtualKey`       |
| `busbar_hook`        | `busbar:index/hook:Hook`                   |
| `busbar_config`      | `busbar:index/config:Config`               |
| `busbar_info` (data) | `busbar:index/getInfo:getInfo` (function)  |

## Example (TypeScript)

```ts
import * as busbar from "@getbusbar/pulumi-busbar";

const info = busbar.getInfo();

const key = new busbar.VirtualKey("primary", {
    // ...inputs matching the busbar_virtual_key schema...
});
```

## Upgrading from Busbar 1.5.5

Config apply documents, including resource outputs, are treated as Pulumi secrets because the boot-file payload can contain inline provider credentials. The JSON sent to the admin API has not changed. The token and client-private-key config accessors also return secret Pulumi outputs, including when the token falls back to the environment variable. Pass these outputs directly to resource inputs. To derive a value from one, use `apply`/`ApplyT` instead of treating the output as a plain string. This keeps derived stack outputs encrypted.

## Building and testing

This repository bridges the upstream Terraform provider revision pinned in `provider/go.mod` and `provider/shim/go.mod`. Only the re-export shim uses a local `replace` directive. The upstream provider's implementation is in an `internal/` package. To expose `provider.New` to the bridge, the repository uses a small re-export shim (`provider/shim/busbarshim`) whose import path descends from the upstream module root.

Generation requires:

- Go 1.26
- A Rust toolchain (cargo)
- The Pulumi CLI version pinned by `github.com/pulumi/pulumi/pkg/v3` in `provider/go.mod`

To print the required Pulumi CLI version, run:

```bash
cargo run --locked --manifest-path tools/sdk-tool/Cargo.toml -- check-pulumi --required-version
```

The bridge uses this external CLI to generate the SDKs, and Make checks the CLI version before it writes generated files. After regeneration, `sdk-tool prepare-go|prepare-nodejs|prepare-python` post-processes the output. These steps come from the std-only Rust crate in `tools/sdk-tool` and preserve the SDK secret accessors, caller-owned constructor arguments, configuration type stubs and package layout. They fail if the generated code no longer matches what they rewrite.

```bash
make provider      # build tfgen, generate schema.json, build the plugin binary into ./bin
make build_sdks    # generate the nodejs, python, and go SDKs
make drift         # regenerate everything and fail if the tree is dirty
```

Run the tests with:

```bash
(cd provider && go test ./...)
(cd provider/shim && go test ./...)
(cd sdk && go test ./...)
(cd sdk/nodejs && npm test)
cargo test --locked --manifest-path tools/sdk-tool/Cargo.toml
```

## Releases

Supported version tags trigger automated validation. Maintainers then publish the provider and SDKs by hand. Publish from a checkout of the stable `v0.x.y` or `v1.x.y` root tag, and run `sdk-tool release` from the tagged commit. Have one maintainer manage the GitHub draft and its assets until publication is complete:

```bash
make build VERSION="$VERSION"
release() { cargo run --quiet --locked --manifest-path tools/sdk-tool/Cargo.toml -- release "$@"; }
release prepare "$VERSION"           # stamp SDK versions
release archives "$VERSION"          # cross-compile into dist/provider
release publish-sdk "$VERSION" --github-repo GetBusbar/pulumi-busbar      # sdk/vVERSION Go module tag
release publish-provider "$VERSION" --github-repo GetBusbar/pulumi-busbar
```

`publish-sdk` and `publish-provider` take `--github-repo OWNER/REPO` to choose the GitHub repository to publish to. This is useful when `origin` does not point to the GitHub repository. Without the option, they use the repository identified by `origin`, and refuse to run when its fetch and push URLs name different repositories. The chosen GitHub repository must already have the root tag, with the same object ID as the local tag.

The archives cover Linux, macOS and Windows on amd64 and arm64. They use Pulumi's `pulumi-resource-busbar-vVERSION-OS-ARCH.tar.gz` naming and come with a `SHA256SUMS` file. The Windows archive contains the `.exe` binary. Use a separate archive destination for each version. To replace an existing archive set, you need a filesystem on macOS or Linux that supports atomic directory exchange.

Sign `SHA256SUMS` and attach build provenance (for example with `cosign sign-blob --bundle SHA256SUMS.sigstore.json SHA256SUMS` or GitHub Artifact Attestations) before publishing the release, so consumers can verify `SHA256SUMS` independently of the release archive storage.

The Go module is in `sdk/`, so `publish-sdk` pushes an `sdk/vVERSION` tag. That tag points to a commit of the generated SDK that descends from the root release tag. The root tag is never moved.

- **Retries:** Retries can reuse matching SDK tags and provider assets. If an existing tag or asset conflicts, the release fails and nothing is replaced. On a draft, a retry checks the completed assets, then replaces any incomplete `starter` assets. Assets are never added to an already-published release.
- **Archive checks:** Publication refuses an archive whose provider binary is not an executable for its target OS and architecture.
- **Archives during publication:** Keep the archive files intact while publication runs. Publication uses its staged snapshot, so the archive builder can regenerate the set in the meantime.
- **v2 releases:** Before you extend the release version check for v2, migrate `sdk/go.mod` and its imports to a `/v2` module path.
- **Prereleases:** Prereleases are not published, and a GitHub release marked as a prerelease is refused. `0.0.0` is not releasable, and version components stop at npm's limit (9007199254740991).

The npm and PyPI packages are built and published separately, from the same tag checkout, after `publish-sdk`.

- **npm:** The package contains what `files` in `sdk/nodejs/package.json` lists (`bin` and `README.md`), plus the files npm always includes.
- **PyPI:** The distribution contains the packages that `find_packages()` discovers in `sdk/python`, plus the `package_data` that `setup.py` declares (`py.typed` and `pulumi-plugin.json`).

These rules don't check `.gitignore`, so ignored files can end up in a release if they match the rules. Stale build output is one example. Run `git status --ignored sdk` first, and publish only files built for this version:

```bash
(cd sdk/nodejs && npm ci && npm pack && npm publish "./getbusbar-pulumi-busbar-$VERSION.tgz" --access public)
(cd sdk/python && rm -rf dist build pulumi_busbar.egg-info && python -m build && twine upload dist/*)
```

## License

Apache-2.0. See [LICENSE](LICENSE). The upstream Terraform provider is also distributed under Apache-2.0.
