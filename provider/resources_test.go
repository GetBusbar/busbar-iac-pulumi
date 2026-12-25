package busbar

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/getbusbar/pulumi-busbar/provider/pkg/version"
	pf "github.com/pulumi/pulumi-terraform-bridge/v3/pkg/pf/tfbridge"
	"github.com/pulumi/pulumi/pkg/v3/codegen/schema"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource/plugin"
	pulumirpc "github.com/pulumi/pulumi/sdk/v3/proto/go"
)

func TestRedactedResourceFieldsAreOptionalSecrets(t *testing.T) {
	provider := Provider()
	for token, name := range map[string]string{"busbar_config": "document", "busbar_hook": "settings"} {
		field := provider.Resources[token].Fields[name]
		if field == nil || field.Secret == nil || !*field.Secret {
			t.Errorf("%s.%s must retain secret metadata", token, name)
		}
		if field == nil || field.MarkAsOptional == nil || !*field.MarkAsOptional {
			t.Errorf("%s.%s must be optional on readback", token, name)
		}
	}
}

func TestConfigDocumentRemainsRequiredOnCreate(t *testing.T) {
	const token = "busbar:index/config:Config"
	spec := schema.PackageSpec{Resources: map[string]schema.ResourceSpec{token: {}}}
	Provider().SchemaPostProcessor(&spec)
	config := spec.Resources[token]
	if !slices.Contains(config.RequiredInputs, "document") || slices.Contains(config.Required, "document") {
		t.Fatal("Config must require document on create and allow it to be absent on readback")
	}
}

func TestPythonUsesBuildVersion(t *testing.T) {
	if !Provider().Python.RespectSchemaVersion {
		t.Fatal("Python SDK must use the provider build version rather than 0.0.0")
	}
}

func TestJavaScriptUsesBuildVersion(t *testing.T) {
	if !Provider().JavaScript.RespectSchemaVersion {
		t.Fatal("JavaScript SDK must use the provider build version rather than ${VERSION}")
	}
}

func TestSchemaPostProcessorEscapesConfigYAMLPlaceholder(t *testing.T) {
	const token = "busbar:index/config:Config"
	desc := strings.Join([]string{
		"```typescript",
		`sha256: "${BUSBAR_ADMIN_TOKEN_SHA256}",`,
		"```",
		"```yaml",
		"                settings:",
		"                  sha256: ${BUSBAR_ADMIN_TOKEN_SHA256}",
		"outputs:",
		"  configVersion: ${running.configVersion}",
		"```",
	}, "\n")
	spec := schema.PackageSpec{
		Resources: map[string]schema.ResourceSpec{
			token: {ObjectTypeSpec: schema.ObjectTypeSpec{Description: desc}},
		},
	}
	Provider().SchemaPostProcessor(&spec)
	got := spec.Resources[token].Description
	if !strings.Contains(got, "sha256: $${BUSBAR_ADMIN_TOKEN_SHA256}") {
		t.Fatalf("YAML block did not escape placeholder:\n%s", got)
	}
	if !strings.Contains(got, `sha256: "${BUSBAR_ADMIN_TOKEN_SHA256}",`) {
		t.Fatalf("TypeScript block should remain unescaped:\n%s", got)
	}
	if !strings.Contains(got, "configVersion: ${running.configVersion}") {
		t.Fatalf("YAML property access should remain unescaped:\n%s", got)
	}
	// Idempotent on second run.
	Provider().SchemaPostProcessor(&spec)
	if spec.Resources[token].Description != got {
		t.Fatalf("SchemaPostProcessor is not idempotent:\n%s", spec.Resources[token].Description)
	}
}

// hasUnescapedPlaceholder reports whether block has a ${BUSBAR_...} placeholder not written as $${BUSBAR_...}.
func hasUnescapedPlaceholder(block string) bool {
	return strings.Contains(strings.ReplaceAll(block, "$${BUSBAR_", ""), "${BUSBAR_")
}

func TestHasUnescapedPlaceholder(t *testing.T) {
	for _, tc := range []struct {
		name  string
		block string
		want  bool
	}{
		{"none", "env: BUSBAR_ADMIN_TOKEN", false},
		{"escaped", "a: $${BUSBAR_A}", false},
		{"unescaped", "a: ${BUSBAR_A}", true},
		{"escaped then unescaped", "a: $${BUSBAR_A}\nb: ${BUSBAR_B}", true},
		{"unescaped then escaped", "b: ${BUSBAR_B}\na: $${BUSBAR_A}", true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := hasUnescapedPlaceholder(tc.block); got != tc.want {
				t.Fatalf("hasUnescapedPlaceholder(%q) = %v, want %v", tc.block, got, tc.want)
			}
		})
	}
}

func TestCommittedSchemaEscapesConfigYAMLPlaceholder(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	var spec schema.PackageSpec
	if err := json.Unmarshal(raw, &spec); err != nil {
		t.Fatal(err)
	}
	desc := spec.Resources["busbar:index/config:Config"].Description
	_, yamlAndAfter, found := strings.Cut(desc, "```yaml\n")
	if !found {
		t.Fatal("Config description missing yaml example block")
	}
	yamlBlock, _, found := strings.Cut(yamlAndAfter, "\n```")
	if !found {
		t.Fatal("Config yaml example block is unterminated")
	}
	if !strings.Contains(yamlBlock, "sha256: $${BUSBAR_ADMIN_TOKEN_SHA256}") {
		t.Fatalf("YAML example missing expected escaped admin token sha256 placeholder:\n%s", yamlBlock)
	}
	if hasUnescapedPlaceholder(yamlBlock) {
		t.Fatalf("YAML example still has unescaped placeholder:\n%s", yamlBlock)
	}
}

func TestSchemaPostProcessorStripsDemotedH1(t *testing.T) {
	const fnTok = "busbar:index/getInfo:getInfo"
	spec := schema.PackageSpec{
		Functions: map[string]schema.FunctionSpec{
			fnTok: {
				Description: "## #<span> busbar.getInfo </span>(Data Source)\n\nRead the gateway version.\n\n## Example Usage",
			},
		},
	}
	Provider().SchemaPostProcessor(&spec)
	got := spec.Functions[fnTok].Description
	if !strings.HasPrefix(got, "Read the gateway version.") || strings.Contains(got, "## #") {
		t.Fatalf("unexpected function description: %q", got)
	}
}

func TestHookIdentityUsesName(t *testing.T) {
	compute := Provider().Resources["busbar_hook"].ComputeID
	if compute == nil {
		t.Fatal("hook identity must delegate to the Terraform name field")
	}
	id, err := compute(context.Background(), resource.PropertyMap{
		"name": resource.NewStringProperty("audit-hook"),
	})
	if err != nil || id != "audit-hook" {
		t.Fatalf("hook identity = %q, %v", id, err)
	}
}

func TestHookPhaseKeepsSingularName(t *testing.T) {
	field := Provider().Resources["busbar_hook"].Fields["phase"]
	if field == nil || field.Name != "phase" {
		t.Fatal("busbar_hook.phase must keep its singular name; the bridge would otherwise pluralize the list to phases")
	}
}

func TestVirtualKeyCredentialsMayBeAbsent(t *testing.T) {
	fields := Provider().Resources["busbar_virtual_key"].Fields
	for _, name := range []string{"expires_at", "issued_public_id", "issued_secret", "token"} {
		field := fields[name]
		if field == nil || field.MarkAsOptional == nil || !*field.MarkAsOptional {
			t.Errorf("%s must be optional for non-issued keys, null expiry, and imports", name)
		}
	}
}

func TestInfoNullableFieldsMayBeAbsent(t *testing.T) {
	fields := Provider().DataSources["busbar_info"].Fields
	for _, name := range []string{"started_at_ms", "node_id", "deployment_id", "incarnation", "crypto_validation"} {
		field := fields[name]
		if field == nil || field.MarkAsOptional == nil || !*field.MarkAsOptional {
			t.Errorf("busbar_info.%s must be optional because the gateway may return null", name)
		}
	}
}

func TestGoImportPathUsesModuleMajor(t *testing.T) {
	original := version.Version
	t.Cleanup(func() { version.Version = original })
	for _, test := range []struct{ version, want string }{
		{"0.0.1", "github.com/getbusbar/pulumi-busbar/sdk/go/busbar"},
		{"2.0.0", "github.com/getbusbar/pulumi-busbar/sdk/v2/go/busbar"},
	} {
		version.Version = test.version
		if got := Provider().Golang.ImportBasePath; got != test.want {
			t.Errorf("version %s import = %q; want %q", test.version, got, test.want)
		}
	}
}

func TestProviderCredentialsKeepSecretsAndEnvironmentDefaults(t *testing.T) {
	config := Provider().Config
	if token := config["token"]; token == nil || token.Secret == nil || !*token.Secret {
		t.Fatal("the admin token must stay secret when regenerating the schema and SDKs")
	}
	for key, env := range map[string]string{"token": "BUSBAR_ADMIN_TOKEN", "endpoint": "BUSBAR_ENDPOINT"} {
		field := config[key]
		if field == nil || field.Default == nil || len(field.Default.EnvVars) != 1 || field.Default.EnvVars[0] != env {
			t.Errorf("%s must fall back to %s like the upstream provider", key, env)
		}
	}
}

func TestHookOnEmptyMayBeAbsent(t *testing.T) {
	field := Provider().Resources["busbar_hook"].Fields["on_empty"]
	if field == nil || field.MarkAsOptional == nil || !*field.MarkAsOptional {
		t.Fatal("on_empty must be optional because an unset policy reads back as null")
	}
}

func TestExplicitEmptyTokenDoesNotActivateAmbientEnvCredential(t *testing.T) {
	t.Setenv("BUSBAR_ADMIN_TOKEN", "ambient-secret-token")
	t.Setenv("BUSBAR_ENDPOINT", "https://ambient.example:8081")

	ctx := context.Background()
	schemaBytes, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	server, err := pf.NewProviderServer(ctx, nil, Provider(), pf.ProviderMetadata{PackageSchema: schemaBytes})
	if err != nil {
		t.Fatal(err)
	}

	for _, tc := range []struct {
		name  string
		props resource.PropertyMap
		want  string
	}{
		{
			name: "empty token",
			props: resource.PropertyMap{
				"endpoint": resource.NewStringProperty("https://explicit.example:8081"),
				"token":    resource.MakeSecret(resource.NewStringProperty("")),
			},
			want: `"token" is empty (explicitly set or from an empty BUSBAR_ADMIN_TOKEN)`,
		},
		{
			name: "empty endpoint",
			props: resource.PropertyMap{
				"endpoint": resource.NewStringProperty(""),
				"token":    resource.MakeSecret(resource.NewStringProperty("explicit-token")),
			},
			want: `"endpoint" is empty (explicitly set or from an empty BUSBAR_ENDPOINT)`,
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			inputs, err := plugin.MarshalProperties(tc.props, plugin.MarshalOptions{KeepSecrets: true})
			if err != nil {
				t.Fatal(err)
			}
			checkResp, checkErr := server.CheckConfig(ctx, &pulumirpc.CheckRequest{
				Urn:  "urn:pulumi:dev::test::pulumi:providers:busbar::explicit",
				News: inputs,
			})
			matched := checkErr != nil && strings.Contains(checkErr.Error(), tc.want)
			for _, failure := range checkResp.GetFailures() {
				if strings.Contains(failure.GetReason(), tc.want) {
					matched = true
				}
			}
			if checkErr == nil && len(checkResp.GetFailures()) == 0 {
				_, cfgErr := server.Configure(ctx, &pulumirpc.ConfigureRequest{
					Args: checkResp.GetInputs(),
				})
				if cfgErr != nil && strings.Contains(cfgErr.Error(), tc.want) {
					matched = true
				}
			}
			if !matched {
				t.Fatalf("expected error containing %q, checkErr=%v failures=%v", tc.want, checkErr, checkResp.GetFailures())
			}
		})
	}

	// Omitting token/endpoint still falls back to ambient environment variables.
	omittedInputs, err := plugin.MarshalProperties(resource.PropertyMap{}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}
	omittedCheck, err := server.CheckConfig(ctx, &pulumirpc.CheckRequest{
		Urn:  "urn:pulumi:dev::test::pulumi:providers:busbar::ambient",
		News: omittedInputs,
	})
	if err != nil || len(omittedCheck.GetFailures()) != 0 {
		t.Fatalf("expected omitted credentials to pass CheckConfig, err=%v failures=%v", err, omittedCheck.GetFailures())
	}
	if _, err := server.Configure(ctx, &pulumirpc.ConfigureRequest{Args: omittedCheck.GetInputs()}); err != nil {
		t.Fatalf("expected omitted credentials to configure from ambient env, got %v", err)
	}
}

func TestEmptyEnvCredentialReportsEnvSource(t *testing.T) {
	t.Setenv("BUSBAR_ADMIN_TOKEN", "")
	t.Setenv("BUSBAR_ENDPOINT", "https://explicit.example:8081")

	ctx := context.Background()
	schemaBytes, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	server, err := pf.NewProviderServer(ctx, nil, Provider(), pf.ProviderMetadata{PackageSchema: schemaBytes})
	if err != nil {
		t.Fatal(err)
	}
	// Simulate Go/Python SDK injecting "" when BUSBAR_ADMIN_TOKEN is set to empty.
	inputs, err := plugin.MarshalProperties(resource.PropertyMap{
		"endpoint": resource.NewStringProperty("https://explicit.example:8081"),
		"token":    resource.MakeSecret(resource.NewStringProperty("")),
	}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}
	checkResp, checkErr := server.CheckConfig(ctx, &pulumirpc.CheckRequest{
		Urn:  "urn:pulumi:dev::test::pulumi:providers:busbar::empty-env",
		News: inputs,
	})
	want := `from an empty BUSBAR_ADMIN_TOKEN`
	matched := checkErr != nil && strings.Contains(checkErr.Error(), want)
	for _, failure := range checkResp.GetFailures() {
		if strings.Contains(failure.GetReason(), want) {
			matched = true
		}
	}
	if checkErr == nil && len(checkResp.GetFailures()) == 0 {
		if _, cfgErr := server.Configure(ctx, &pulumirpc.ConfigureRequest{Args: checkResp.GetInputs()}); cfgErr != nil && strings.Contains(cfgErr.Error(), want) {
			matched = true
		}
	}
	if !matched {
		t.Fatalf("expected error containing %q, checkErr=%v failures=%v", want, checkErr, checkResp.GetFailures())
	}
}

func TestOmittedInputWithEmptyEnvCredentialFails(t *testing.T) {
	ctx := context.Background()
	schemaBytes, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	server, err := pf.NewProviderServer(ctx, nil, Provider(), pf.ProviderMetadata{PackageSchema: schemaBytes})
	if err != nil {
		t.Fatal(err)
	}

	cases := []struct {
		name     string
		tokenEnv string
		epEnv    string
		props    resource.PropertyMap
		want     string
	}{
		{
			name:     "omitted-token-empty-env",
			tokenEnv: "",
			epEnv:    "https://explicit.example:8081",
			props: resource.PropertyMap{
				"endpoint": resource.NewStringProperty("https://explicit.example:8081"),
			},
			want: "Missing busbar admin token",
		},
		{
			name:     "omitted-endpoint-empty-env",
			tokenEnv: "valid-token",
			epEnv:    "",
			props: resource.PropertyMap{
				"token": resource.MakeSecret(resource.NewStringProperty("valid-token")),
			},
			want: "Missing busbar endpoint",
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv("BUSBAR_ADMIN_TOKEN", tc.tokenEnv)
			t.Setenv("BUSBAR_ENDPOINT", tc.epEnv)

			inputs, err := plugin.MarshalProperties(tc.props, plugin.MarshalOptions{KeepSecrets: true})
			if err != nil {
				t.Fatal(err)
			}
			checkResp, checkErr := server.CheckConfig(ctx, &pulumirpc.CheckRequest{
				Urn:  "urn:pulumi:dev::test::pulumi:providers:busbar::" + tc.name,
				News: inputs,
			})
			matched := checkErr != nil && strings.Contains(checkErr.Error(), tc.want)
			for _, failure := range checkResp.GetFailures() {
				if strings.Contains(failure.GetReason(), tc.want) {
					matched = true
				}
			}
			if checkErr == nil && len(checkResp.GetFailures()) == 0 {
				if _, cfgErr := server.Configure(ctx, &pulumirpc.ConfigureRequest{Args: checkResp.GetInputs()}); cfgErr != nil && strings.Contains(cfgErr.Error(), tc.want) {
					matched = true
				}
			}
			if !matched {
				t.Fatalf("expected error containing %q, checkErr=%v failures=%v", tc.want, checkErr, checkResp.GetFailures())
			}
		})
	}
}

func TestHookDiffSetsDeleteBeforeReplaceOnImmutableGrantChange(t *testing.T) {
	ctx := context.Background()
	schemaBytes, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	server, err := pf.NewProviderServer(ctx, nil, Provider(), pf.ProviderMetadata{PackageSchema: schemaBytes})
	if err != nil {
		t.Fatal(err)
	}
	cfgInputs, err := plugin.MarshalProperties(resource.PropertyMap{
		"endpoint": resource.NewStringProperty("https://explicit.example:8081"),
		"token":    resource.MakeSecret(resource.NewStringProperty("explicit-token")),
	}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := server.Configure(ctx, &pulumirpc.ConfigureRequest{Args: cfgInputs}); err != nil {
		t.Fatalf("Configure failed: %v", err)
	}

	base := resource.PropertyMap{
		"name":   resource.NewStringProperty("quality-ranker"),
		"kind":   resource.NewStringProperty("gate"),
		"module": resource.NewStringProperty("guardrails"),
		"prompt": resource.NewStringProperty("rw"),
		"user":   resource.NewStringProperty("ro"),
	}
	olds, err := plugin.MarshalProperties(base, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}

	for _, tc := range []struct {
		field string
		value string
	}{
		{"kind", "tap"},
		{"prompt", "no"},
		{"user", "no"},
	} {
		t.Run("replace_"+tc.field, func(t *testing.T) {
			next := base.Copy()
			next[resource.PropertyKey(tc.field)] = resource.NewStringProperty(tc.value)
			news, err := plugin.MarshalProperties(next, plugin.MarshalOptions{KeepSecrets: true})
			if err != nil {
				t.Fatal(err)
			}
			diffResp, err := server.Diff(ctx, &pulumirpc.DiffRequest{
				Id:        "quality-ranker",
				Urn:       "urn:pulumi:dev::test::busbar:index/hook:Hook::ranker",
				OldInputs: olds,
				Olds:      olds,
				News:      news,
			})
			if err != nil {
				t.Fatalf("Diff(%s) failed: %v", tc.field, err)
			}
			if !diffResp.GetDeleteBeforeReplace() {
				t.Fatalf("Diff(%s): DeleteBeforeReplace=false, replaces=%v; want true", tc.field, diffResp.GetReplaces())
			}
		})
	}
}
