package busbar

import (
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"

	"github.com/pulumi/pulumi-terraform-bridge/v3/pkg/tfbridge"
)

func TestGeneratedDocumentationInputs(t *testing.T) {
	input := []byte("admin_token = var.busbar_admin_token\nBUSBAR_CONFIG_OVERLAY and issue_aws_credential; `issue_aws_credential`")
	edits := Provider().DocRules.EditRules(nil)
	output, err := edits[0].Edit("config.md", input)
	if err != nil {
		t.Fatal(err)
	}
	text := string(output)
	for _, want := range []string{`admin_token = "replace-with-your-admin-token"`, "`BUSBAR_CONFIG_OVERLAY`", "`issue_aws_credential`"} {
		if !strings.Contains(text, want) {
			t.Fatalf("missing %q in documentation: %s", want, text)
		}
	}
	if strings.Contains(text, "var.busbar_admin_token") || strings.Contains(text, "``") {
		t.Fatal("unresolved variable or duplicated inline-code delimiter")
	}
}

func TestGeneratedDocumentationLeavesCodeBlocksLiteral(t *testing.T) {
	input := "Set BUSBAR_CONFIG_OVERLAY.\n```hcl\nissue_aws_credential = true\n```\nThen issue_aws_credential."
	var edit tfbridge.DocsEdit
	for _, candidate := range Provider().DocRules.EditRules(nil) {
		if candidate.Path == "*" {
			edit = candidate
		}
	}
	if edit.Edit == nil {
		t.Fatal("documentation edit must apply to every upstream page")
	}
	output, err := edit.Edit("virtual_key.md", []byte(input))
	if err != nil {
		t.Fatal(err)
	}
	want := "Set `BUSBAR_CONFIG_OVERLAY`.\n```hcl\nissue_aws_credential = true\n```\nThen `issue_aws_credential`."
	if string(output) != want {
		t.Fatalf("documentation = %q; want %q", output, want)
	}
}

func TestGeneratedDocumentationQuotesWholeNamesOutsideCodeSpans(t *testing.T) {
	input := "Set `BUSBAR_CONFIG_OVERLAY=/etc/overlay.yaml` or BUSBAR_CONFIG_OVERLAY_DIR; " +
		"``issue_aws_credential`` and issue_aws_credentials differ from issue_aws_credential."
	output, err := prepareUpstreamDocs("virtual_key.md", []byte(input))
	if err != nil {
		t.Fatal(err)
	}
	want := "Set `BUSBAR_CONFIG_OVERLAY=/etc/overlay.yaml` or `BUSBAR_CONFIG_OVERLAY_DIR`; " +
		"``issue_aws_credential`` and `issue_aws_credentials` differ from `issue_aws_credential`."
	if string(output) != want {
		t.Fatalf("documentation = %q; want %q", output, want)
	}
}

func TestGeneratedDocumentationKeepsPairedIdentifiersOutOfEmphasis(t *testing.T) {
	for _, test := range []struct{ input, want string }{
		// Two underscores on one line would otherwise render as config*generation.
		{
			"- `config_version` (Number) Records the durable config_generation; older gateways omit config_generation.",
			"- `config_version` (Number) Records the durable `config_generation`; older gateways omit `config_generation`.",
		},
		{
			"- `expires_in` (String) Conflicts with expires_at. Unset with expires_at unset uses the default.",
			"- `expires_in` (String) Conflicts with `expires_at`. Unset with `expires_at` unset uses the default.",
		},
		// A lone underscore cannot pair, so example values keep their literal spelling.
		{
			"- `id` (String) Server-assigned key id (e.g. vk_0123456789abcdef).",
			"- `id` (String) Server-assigned key id (e.g. vk_0123456789abcdef).",
		},
		// Paths, dotted names and hyphenated words are not standalone identifiers.
		{
			"See https://example.test/a_b/c_d and settings.max_retries or pre-hook_one_two.",
			"See https://example.test/a_b/c_d and settings.max_retries or pre-hook_one_two.",
		},
	} {
		output, err := prepareUpstreamDocs("virtual_key.md", []byte(test.input))
		if err != nil {
			t.Fatal(err)
		}
		if string(output) != test.want {
			t.Errorf("documentation = %q; want %q", output, test.want)
		}
	}
}

func TestCommittedSchemaHasNoEmphasisCorruptedIdentifiers(t *testing.T) {
	schema, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	if match := regexp.MustCompile(`[a-z]\*[a-z]+`).Find(schema); match != nil {
		t.Fatalf("schema renders a snake_case identifier as emphasis: %q", match)
	}
}
