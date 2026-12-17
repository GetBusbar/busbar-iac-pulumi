// Copyright 2024, GetBusbar.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//	http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

package busbar

import (
	"bytes"
	_ "embed"
	"fmt"
	"path"
	"regexp"
	"slices"

	tfpf "github.com/GetBusbar/terraform-provider-busbar/shim/busbarshim"
	pf "github.com/pulumi/pulumi-terraform-bridge/v3/pkg/pf/tfbridge"
	"github.com/pulumi/pulumi-terraform-bridge/v3/pkg/tfbridge"
	shim "github.com/pulumi/pulumi-terraform-bridge/v3/pkg/tfshim"
	"github.com/pulumi/pulumi/pkg/v3/codegen/schema"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource"

	"github.com/getbusbar/pulumi-busbar/provider/pkg/version"
)

// mainPkg is the name of the Pulumi package this provider ships.
const mainPkg = "busbar"

// mainMod is the primary namespace tokens live under.
const mainMod = "index"

const repositoryURL = "https://github.com/getbusbar/pulumi-busbar"

//go:embed cmd/pulumi-resource-busbar/bridge-metadata.json
var bridgeMetadata []byte

//go:embed docs/info.md
var infoDocs []byte

// upstreamLicense is the license the upstream Terraform provider is distributed
// under, as recorded in the published provider module LICENSE.
var upstreamLicense = tfbridge.Apache20LicenseType

// Provider returns the tfbridge.ProviderInfo mapping the upstream
// terraform-provider-busbar (a Terraform Plugin Framework provider, protocol 6)
// into a Pulumi provider.
func Provider() tfbridge.ProviderInfo {
	info := tfbridge.ProviderInfo{
		// Wire the upstream Plugin Framework provider via the pf shim. The
		// upstream factory is provider.New(version) which returns a
		// func() provider.Provider.
		P: pf.ShimProvider(tfpf.New(version.Version)()),

		Name:              mainPkg,
		DisplayName:       "Busbar",
		Publisher:         "GetBusbar",
		Description:       "A Pulumi package for creating and managing Busbar LLM gateway resources through its admin API.",
		Keywords:          []string{"pulumi", "busbar", "llm", "gateway", "ai", "category/utility"},
		License:           "Apache-2.0",
		Homepage:          "https://getbusbar.com",
		Repository:        repositoryURL,
		GitHubOrg:         "GetBusbar",
		TFProviderLicense: &upstreamLicense,
		Version:           version.Version,
		PluginDownloadURL: "github://api.github.com/getbusbar",
		MetadataInfo:      tfbridge.NewProviderMetadata(bridgeMetadata),
		DocRules: &tfbridge.DocRuleInfo{
			EditRules: func(defaults []tfbridge.DocsEdit) []tfbridge.DocsEdit {
				return append(defaults, tfbridge.DocsEdit{Path: "*", Edit: prepareUpstreamDocs})
			},
		},

		// Environment fallbacks matching the upstream provider.
		PreConfigureCallback: rejectExplicitEmptyCredentials,
		Config: map[string]*tfbridge.SchemaInfo{
			"endpoint": {
				Default: &tfbridge.DefaultInfo{
					EnvVars: []string{"BUSBAR_ENDPOINT"},
				},
			},
			"token": {
				Secret: tfbridge.True(),
				Default: &tfbridge.DefaultInfo{
					EnvVars: []string{"BUSBAR_ADMIN_TOKEN"},
				},
			},
		},

		Resources: map[string]*tfbridge.ResourceInfo{
			"busbar_virtual_key": {
				Tok: tfbridge.MakeResource(mainPkg, mainMod, "VirtualKey"),
				Fields: map[string]*tfbridge.SchemaInfo{
					"expires_at":       {MarkAsOptional: tfbridge.True()},
					"issued_public_id": {MarkAsOptional: tfbridge.True()},
					"issued_secret":    {MarkAsOptional: tfbridge.True()},
					"token":            {MarkAsOptional: tfbridge.True()},
				},
			},
			"busbar_hook": {
				Tok:       tfbridge.MakeResource(mainPkg, mainMod, "Hook"),
				ComputeID: tfbridge.DelegateIDField("name", mainPkg, repositoryURL),
				Fields: map[string]*tfbridge.SchemaInfo{
					// Keep the canonical field name instead of pluralizing this list.
					"phase":    {Name: "phase"},
					"on_empty": {MarkAsOptional: tfbridge.True()},
					"settings": {MarkAsOptional: tfbridge.True(), Secret: tfbridge.True()},
				},
			},
			"busbar_config": {
				Tok: tfbridge.MakeResource(mainPkg, mainMod, "Config"),
				Fields: map[string]*tfbridge.SchemaInfo{
					"document": {Secret: tfbridge.True(), MarkAsOptional: tfbridge.True()},
				},
			},
		},

		DataSources: map[string]*tfbridge.DataSourceInfo{
			"busbar_info": {
				Tok:  tfbridge.MakeDataSource(mainPkg, mainMod, "getInfo"),
				Docs: &tfbridge.DocInfo{Markdown: infoDocs},
				Fields: map[string]*tfbridge.SchemaInfo{
					"started_at_ms":     {MarkAsOptional: tfbridge.True()},
					"node_id":           {MarkAsOptional: tfbridge.True()},
					"deployment_id":     {MarkAsOptional: tfbridge.True()},
					"incarnation":       {MarkAsOptional: tfbridge.True()},
					"crypto_validation": {MarkAsOptional: tfbridge.True()},
				},
			},
		},

		SchemaPostProcessor: func(spec *schema.PackageSpec) {
			// MarkAsOptional applies to both sides of the schema. Config still
			// needs its full document on create even though reads can omit it.
			const token = "busbar:index/config:Config"
			if config, ok := spec.Resources[token]; ok && !slices.Contains(config.RequiredInputs, "document") {
				config.RequiredInputs = append(config.RequiredInputs, "document")
				slices.Sort(config.RequiredInputs)
				spec.Resources[token] = config
			}
		},
		JavaScript: &tfbridge.JavaScriptInfo{
			PackageName: "@getbusbar/pulumi-busbar",
			DevDependencies: map[string]string{
				"@types/node": "^18",
			},
		},
		Python: &tfbridge.PythonInfo{
			PackageName:          "pulumi_busbar",
			RespectSchemaVersion: true,
		},
		Golang: &tfbridge.GolangInfo{
			ImportBasePath: path.Join(
				"github.com/getbusbar/pulumi-busbar/sdk",
				tfbridge.GetModuleMajorVersion(version.Version),
				"go",
				"busbar",
			),
			GenerateResourceContainerTypes: true,
		},
	}

	info.SetAutonaming(255, "-")

	return info
}

func rejectExplicitEmptyCredentials(vars resource.PropertyMap, _ shim.ResourceConfig) error {
	envVars := map[resource.PropertyKey]string{
		"token":    "BUSBAR_ADMIN_TOKEN",
		"endpoint": "BUSBAR_ENDPOINT",
	}
	for _, key := range []resource.PropertyKey{"token", "endpoint"} {
		v, ok := vars[key]
		if !ok {
			continue
		}
		if v.IsSecret() {
			v = v.SecretValue().Element
		}
		if v.IsString() && v.StringValue() == "" {
			return fmt.Errorf("%q is empty (explicitly set or from an empty %s); set a non-empty value", key, envVars[key])
		}
	}
	return nil
}

// literalAPINames matches whole API names only, never a prefix of a longer identifier.
var literalAPINames = regexp.MustCompile(`\b(BUSBAR_CONFIG_OVERLAY|issue_aws_credential)\b`)

var backtickRuns = regexp.MustCompile("`+")

// appendDocText appends text, quoting literal API names unless it is inside a code span.
func appendDocText(edited, text []byte, outsideCode bool) []byte {
	if outsideCode {
		text = literalAPINames.ReplaceAll(text, []byte("`${1}`"))
	}
	return append(edited, text...)
}

// prepareUpstreamDocs runs before the bridge translates HCL examples and parses
// Markdown. Keep examples self-contained and literal API names out of emphasis.
func prepareUpstreamDocs(_ string, content []byte) ([]byte, error) {
	adminToken := []byte("var.busbar_admin_token")
	if bytes.Contains(content, adminToken) {
		content = bytes.ReplaceAll(content, adminToken, []byte(`"replace-with-your-admin-token"`))
	}
	lines := bytes.Split(content, []byte("\n"))
	inCode := false
	for i, line := range lines {
		if bytes.HasPrefix(bytes.TrimSpace(line), []byte("```")) {
			inCode = !inCode
			continue
		}
		if inCode {
			continue
		}
		// Text between alternate backtick runs is an inline code span; leave spans as written.
		runs := backtickRuns.FindAllIndex(line, -1)
		var edited []byte
		start := 0
		for k, run := range runs {
			edited = appendDocText(edited, line[start:run[0]], k%2 == 0)
			edited = append(edited, line[run[0]:run[1]]...)
			start = run[1]
		}
		lines[i] = appendDocText(edited, line[start:], len(runs)%2 == 0)
	}
	return bytes.Join(lines, []byte("\n")), nil
}
