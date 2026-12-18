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
	"strings"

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
				Tok:                 tfbridge.MakeResource(mainPkg, mainMod, "Hook"),
				ComputeID:           tfbridge.DelegateIDField("name", mainPkg, repositoryURL),
				DeleteBeforeReplace: true,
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
			if config, ok := spec.Resources[token]; ok {
				if !slices.Contains(config.RequiredInputs, "document") {
					config.RequiredInputs = append(config.RequiredInputs, "document")
					slices.Sort(config.RequiredInputs)
				}
				config.Description = escapeYAMLExamplePlaceholders(config.Description)
				spec.Resources[token] = config
			}
			for tok, res := range spec.Resources {
				res.Description = stripDemotedH1(restoreLiteralSnakeIdentifiers(res.Description))
				spec.Resources[tok] = res
			}
			for tok, fn := range spec.Functions {
				fn.Description = stripDemotedH1(fn.Description)
				spec.Functions[tok] = fn
			}
		},
		JavaScript: &tfbridge.JavaScriptInfo{
			PackageName:          "@getbusbar/pulumi-busbar",
			RespectSchemaVersion: true,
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

// literalSnakeIdentifiers are non-property snake_case identifiers (such as
// gateway admin verbs) that must keep their literal names instead of being
// backticked and camel-cased by the bridge's docs fixup.
var literalSnakeIdentifiers = map[string]bool{
	"get_hooks":  true,
	"post_hooks": true,
}

func restoreLiteralSnakeIdentifiers(description string) string {
	for ident := range literalSnakeIdentifiers {
		escaped := strings.ReplaceAll(ident, "_", `\_`)
		description = strings.ReplaceAll(description, escaped, "`"+ident+"`")
	}
	return description
}

// stripDemotedH1 removes the malformed "## # <span ...>...</span> (...)" line
// that pulumi-terraform-bridge emits from a leading Markdown H1 heading.
func stripDemotedH1(description string) string {
	if !strings.HasPrefix(description, "## #") {
		return description
	}
	if _, rest, ok := strings.Cut(description, "\n\n"); ok {
		return rest
	}
	return description
}

func escapeYAMLExamplePlaceholders(description string) string {
	const placeholder = "${BUSBAR_ADMIN_TOKEN_SHA256}"
	const escaped = "$${BUSBAR_ADMIN_TOKEN_SHA256}"
	lines := strings.Split(description, "\n")
	inYAML := false
	for i, line := range lines {
		trimmed := strings.TrimSpace(line)
		if !inYAML {
			if trimmed == "```yaml" || strings.HasPrefix(trimmed, "```yaml ") {
				inYAML = true
			}
			continue
		}
		if strings.HasPrefix(trimmed, "```") {
			inYAML = false
			continue
		}
		if strings.Contains(line, placeholder) {
			lines[i] = replaceUnescapedPlaceholder(line, placeholder, escaped)
		}
	}
	return strings.Join(lines, "\n")
}

func replaceUnescapedPlaceholder(line, placeholder, escaped string) string {
	var out strings.Builder
	rest := line
	for {
		idx := strings.Index(rest, placeholder)
		if idx < 0 {
			out.WriteString(rest)
			return out.String()
		}
		if idx > 0 && rest[idx-1] == '$' {
			out.WriteString(rest[:idx+len(placeholder)])
		} else {
			out.WriteString(rest[:idx])
			out.WriteString(escaped)
		}
		rest = rest[idx+len(placeholder):]
	}
}

// snakeIdentifiers matches whole identifiers with an internal underscore, never part of a longer one.
var snakeIdentifiers = regexp.MustCompile(`\b[A-Za-z][A-Za-z0-9]*(?:_[A-Za-z0-9]+)+\b`)

var backtickRuns = regexp.MustCompile("`+")

// quotableIdentifiers returns the snake_case identifiers in text that stand
// alone, skipping parts of paths, dotted names and hyphenated words.
func quotableIdentifiers(text []byte) [][]int {
	var found [][]int
	for _, match := range snakeIdentifiers.FindAllIndex(text, -1) {
		start, end := match[0], match[1]
		if start > 0 && bytes.IndexByte([]byte("/.-"), text[start-1]) >= 0 {
			continue
		}
		if end < len(text) && (text[end] == '/' || text[end] == '-' ||
			(text[end] == '.' && end+1 < len(text) && isAlphanumeric(text[end+1]))) {
			continue
		}
		found = append(found, match)
	}
	return found
}

func isAlphanumeric(b byte) bool {
	return b >= '0' && b <= '9' || b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z'
}

// quoteSnakeIdentifiers backticks standalone snake_case identifiers outside
// inline code when the line holds two or more of their underscores, which
// Markdown can pair into emphasis (config_generation ... config_generation
// would read config*generation). Lines with a single underscore are left
// alone because the bridge rewrites quoted names into language-specific
// property names. Non-property identifiers in literalSnakeIdentifiers are
// escaped instead of backticked so neither Markdown emphasis nor property
// renaming alters them.
func quoteSnakeIdentifiers(line []byte) []byte {
	// Text between alternate backtick runs is an inline code span; leave spans as written.
	runs := backtickRuns.FindAllIndex(line, -1)
	segments := make([][]byte, 0, len(runs)+1)
	start := 0
	for _, run := range runs {
		segments = append(segments, line[start:run[0]])
		start = run[1]
	}
	segments = append(segments, line[start:])
	underscores := 0
	hasLiteral := false
	for k := 0; k < len(segments); k += 2 {
		for _, match := range quotableIdentifiers(segments[k]) {
			ident := segments[k][match[0]:match[1]]
			if literalSnakeIdentifiers[string(ident)] {
				hasLiteral = true
				continue
			}
			underscores += bytes.Count(ident, []byte("_"))
		}
	}
	if underscores < 2 && !hasLiteral {
		return line
	}
	var edited []byte
	for k, segment := range segments {
		if k%2 == 0 {
			last := 0
			for _, match := range quotableIdentifiers(segment) {
				ident := segment[match[0]:match[1]]
				isLiteral := literalSnakeIdentifiers[string(ident)]
				if !isLiteral && underscores < 2 {
					continue
				}
				edited = append(edited, segment[last:match[0]]...)
				if isLiteral {
					edited = append(edited, bytes.ReplaceAll(ident, []byte("_"), []byte(`\_`))...)
				} else {
					edited = append(edited, '`')
					edited = append(edited, ident...)
					edited = append(edited, '`')
				}
				last = match[1]
			}
			segment = segment[last:]
		}
		edited = append(edited, segment...)
		if k < len(runs) {
			edited = append(edited, line[runs[k][0]:runs[k][1]]...)
		}
	}
	return edited
}

// prepareUpstreamDocs runs before the bridge translates HCL examples and parses
// Markdown. Keep examples self-contained and identifiers out of emphasis.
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
		lines[i] = quoteSnakeIdentifiers(line)
	}
	return bytes.Join(lines, []byte("\n")), nil
}
