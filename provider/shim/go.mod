// This module intentionally uses an import path that descends from the upstream
// terraform-provider-busbar module root, so its package may import the
// upstream internal/provider package. It is wired into the bridge program via a
// go.mod replace directive; it is never published.
module github.com/GetBusbar/terraform-provider-busbar/shim

go 1.26.12

require (
	github.com/GetBusbar/terraform-provider-busbar v0.2.5-0.20261225033926-928cf3ebfbeb
	github.com/hashicorp/terraform-plugin-framework v1.19.0
)

require (
	github.com/fatih/color v1.18.0 // indirect
	github.com/hashicorp/go-hclog v1.6.3 // indirect
	github.com/hashicorp/go-uuid v1.0.3 // indirect
	github.com/hashicorp/terraform-plugin-go v0.31.0 // indirect
	github.com/hashicorp/terraform-plugin-log v0.10.0 // indirect
	github.com/mattn/go-colorable v0.1.14 // indirect
	github.com/mattn/go-isatty v0.0.20 // indirect
	github.com/mitchellh/go-testing-interface v1.14.1 // indirect
	github.com/vmihailenco/msgpack/v5 v5.4.1 // indirect
	github.com/vmihailenco/tagparser/v2 v2.0.0 // indirect
	golang.org/x/sys v0.50.0 // indirect
)
