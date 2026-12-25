// Package busbarshim re-exports the upstream terraform-provider-busbar
// provider factory so it can be consumed from outside the upstream module.
//
// The upstream provider implementation lives in its module's internal/provider
// package, which Go forbids importing from an unrelated module path. Because
// this package's import path descends from the same module root
// (github.com/GetBusbar/terraform-provider-busbar/...), it is permitted to
// import the internal package and re-export the public New factory. The Pulumi
// bridge program then depends on this shim instead of the internal package.
package busbarshim

import (
	"context"
	"fmt"
	"strings"

	"github.com/GetBusbar/terraform-provider-busbar/internal/provider"
	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	fwprovider "github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// New returns a Terraform Plugin Framework provider factory for the given
// build version, wrapping busbar_virtual_key.Create so partial create errors
// surface the minted key ID or pending operation ID (since pulumi-terraform-bridge
// drops partial state when Create returns error diagnostics).
func New(version string) func() fwprovider.Provider {
	base := provider.New(version)
	return func() fwprovider.Provider {
		return &pulumiProviderWrapper{inner: base()}
	}
}

type pulumiProviderWrapper struct {
	inner fwprovider.Provider
}

func (p *pulumiProviderWrapper) Metadata(ctx context.Context, req fwprovider.MetadataRequest, resp *fwprovider.MetadataResponse) {
	p.inner.Metadata(ctx, req, resp)
}

func (p *pulumiProviderWrapper) Schema(ctx context.Context, req fwprovider.SchemaRequest, resp *fwprovider.SchemaResponse) {
	p.inner.Schema(ctx, req, resp)
}

func (p *pulumiProviderWrapper) Configure(ctx context.Context, req fwprovider.ConfigureRequest, resp *fwprovider.ConfigureResponse) {
	p.inner.Configure(ctx, req, resp)
}

func (p *pulumiProviderWrapper) DataSources(ctx context.Context) []func() datasource.DataSource {
	return p.inner.DataSources(ctx)
}

func (p *pulumiProviderWrapper) Resources(ctx context.Context) []func() resource.Resource {
	orig := p.inner.Resources(ctx)
	wrapped := make([]func() resource.Resource, len(orig))
	for i, factory := range orig {
		f := factory
		wrapped[i] = func() resource.Resource {
			res := f()
			var md resource.MetadataResponse
			res.Metadata(ctx, resource.MetadataRequest{ProviderTypeName: "busbar"}, &md)
			if md.TypeName == "busbar_virtual_key" {
				return &virtualKeyCreateWrapper{Resource: res}
			}
			return res
		}
	}
	return wrapped
}

// virtualKeyCreateWrapper delegates all resource interfaces to the upstream
// busbar_virtual_key resource and enriches partial-create error diagnostics
// with the minted key ID or pending operation ID that the Pulumi bridge drops.
type virtualKeyCreateWrapper struct {
	resource.Resource
}

func (w *virtualKeyCreateWrapper) Configure(ctx context.Context, req resource.ConfigureRequest, resp *resource.ConfigureResponse) {
	if c, ok := w.Resource.(resource.ResourceWithConfigure); ok {
		c.Configure(ctx, req, resp)
	}
}

func (w *virtualKeyCreateWrapper) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	if imp, ok := w.Resource.(resource.ResourceWithImportState); ok {
		imp.ImportState(ctx, req, resp)
	}
}

func (w *virtualKeyCreateWrapper) ModifyPlan(ctx context.Context, req resource.ModifyPlanRequest, resp *resource.ModifyPlanResponse) {
	if mp, ok := w.Resource.(resource.ResourceWithModifyPlan); ok {
		mp.ModifyPlan(ctx, req, resp)
	}
}

func (w *virtualKeyCreateWrapper) ValidateConfig(ctx context.Context, req resource.ValidateConfigRequest, resp *resource.ValidateConfigResponse) {
	if vc, ok := w.Resource.(resource.ResourceWithValidateConfig); ok {
		vc.ValidateConfig(ctx, req, resp)
	}
}

func (w *virtualKeyCreateWrapper) UpgradeState(ctx context.Context) map[int64]resource.StateUpgrader {
	if us, ok := w.Resource.(resource.ResourceWithUpgradeState); ok {
		return us.UpgradeState(ctx)
	}
	return nil
}

func (w *virtualKeyCreateWrapper) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	w.Resource.Create(ctx, req, resp)
	if !resp.Diagnostics.HasError() || resp.State.Raw.IsNull() {
		return
	}
	var id types.String
	if diags := resp.State.GetAttribute(ctx, path.Root("id"), &id); diags.HasError() || id.IsNull() || id.IsUnknown() {
		return
	}
	keyID := id.ValueString()
	if keyID == "" {
		return
	}
	var notice diag.Diagnostics
	if strings.HasPrefix(keyID, "terraform-mint-") || strings.HasPrefix(keyID, "pending:") {
		op := strings.TrimPrefix(keyID, "pending:")
		notice.AddError(
			"Virtual key create outcome uncertain (Pulumi state not saved)",
			fmt.Sprintf("Operation %s may have minted a key on the gateway, but Pulumi could not save partial state. Inspect GET /api/v1/admin/operations/%s and GET /api/v1/admin/keys, then revoke or import any created key before re-running pulumi up.", op, op),
		)
	} else {
		notice.AddError(
			"Virtual key created on gateway (Pulumi state not saved)",
			fmt.Sprintf("The gateway created virtual key %s, but Pulumi could not save partial state because create returned an error. Adopt it with `pulumi import busbar:index/virtualKey:VirtualKey <name> %s` or revoke it via DELETE /api/v1/admin/keys/%s before re-running pulumi up.", keyID, keyID, keyID),
		)
	}
	notice.Append(resp.Diagnostics...)
	resp.Diagnostics = notice
}
