package busbar

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	pf "github.com/pulumi/pulumi-terraform-bridge/v3/pkg/pf/tfbridge"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource/plugin"
	pulumirpc "github.com/pulumi/pulumi/sdk/v3/proto/go"
)

func configuredTestServer(t *testing.T, endpoint string) pulumirpc.ResourceProviderServer {
	t.Helper()
	ctx := context.Background()
	schemaBytes, err := os.ReadFile(filepath.Join("cmd", "pulumi-resource-busbar", "schema-embed.json"))
	if err != nil {
		t.Fatal(err)
	}
	server, err := pf.NewProviderServer(ctx, nil, Provider(), pf.ProviderMetadata{PackageSchema: schemaBytes})
	if err != nil {
		t.Fatal(err)
	}
	args, err := plugin.MarshalProperties(resource.PropertyMap{
		"endpoint": resource.NewStringProperty(endpoint),
		"token":    resource.MakeSecret(resource.NewStringProperty("test-admin-token")),
	}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := server.Configure(ctx, &pulumirpc.ConfigureRequest{Args: args}); err != nil {
		t.Fatalf("Configure failed: %v", err)
	}
	return server
}

// U1: Pulumi can delete a Hook even though pulumi-terraform-bridge never sends
// private state on Delete.
func TestHookDeleteWorksThroughPulumiBridge(t *testing.T) {
	const hookView = `{"on_error":"reject","on_empty":null,"timeout_ms":0,"default":false,"global":false,"fires_at":[],"attachments":[],"name":"observer","kind":"gate","transport":{"kind":"plugin","target":"observer"},"prompt":"ro","user":"no","phase":[],"groups":[],"signals":[],"settings_keys":[],"priority":9}`
	const etag7 = `"dep_0123456789abcdef0123456789abcdef.7"`
	const etag8 = `"dep_0123456789abcdef0123456789abcdef.8"`
	const etag9 = `"dep_0123456789abcdef0123456789abcdef.9"`

	var deletes atomic.Int32
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.Method + " " + r.URL.Path {
		case "GET /api/v1/admin/hooks":
			w.Header().Set("ETag", etag7)
			_, _ = io.WriteString(w, `{"items":[],"next_cursor":null}`)
		case "POST /api/v1/admin/hooks":
			w.Header().Set("ETag", etag8)
			w.WriteHeader(http.StatusCreated)
			_, _ = io.WriteString(w, hookView)
		case "GET /api/v1/admin/hooks/observer":
			w.Header().Set("ETag", etag8)
			_, _ = io.WriteString(w, hookView)
		case "DELETE /api/v1/admin/hooks/observer":
			deletes.Add(1)
			if got := r.Header.Get("If-Match"); got != etag8 {
				t.Errorf("DELETE If-Match = %q, want %q", got, etag8)
			}
			w.Header().Set("ETag", etag9)
			w.WriteHeader(http.StatusNoContent)
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
			w.WriteHeader(http.StatusBadRequest)
		}
	}))
	defer gateway.Close()

	ctx := context.Background()
	server := configuredTestServer(t, gateway.URL)
	urn := string(resource.NewURN("stack", "proj", "", "busbar:index/hook:Hook", "observer"))

	inputs, err := plugin.MarshalProperties(resource.PropertyMap{
		"name":   resource.NewStringProperty("observer"),
		"kind":   resource.NewStringProperty("gate"),
		"module": resource.NewStringProperty("observer"),
		"prompt": resource.NewStringProperty("ro"),
		"user":   resource.NewStringProperty("no"),
	}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}

	created, err := server.Create(ctx, &pulumirpc.CreateRequest{Urn: urn, Properties: inputs})
	if err != nil {
		t.Fatalf("Hook Create failed: %v", err)
	}
	if _, err := server.Delete(ctx, &pulumirpc.DeleteRequest{
		Id:         created.Id,
		Urn:        urn,
		Properties: created.Properties,
	}); err != nil {
		t.Fatalf("Hook Delete failed: %v", err)
	}
	if deletes.Load() != 1 {
		t.Fatalf("expected 1 DELETE, got %d", deletes.Load())
	}
}

// U2: A partial VirtualKey create failure surfaces the minted key ID and
// cleanup/import instructions in the Pulumi error without leaking the secret token.
func TestVirtualKeyPartialCreateSurfacesKeyIDWithoutSecret(t *testing.T) {
	const secretToken = "bbk_super_secret_do_not_leak"
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.Method + " " + r.URL.Path {
		case "POST /api/v1/admin/keys":
			w.Header().Set("ETag", `"vk_partial123.1"`)
			w.WriteHeader(http.StatusCreated)
			_, _ = io.WriteString(w, `{"id":"vk_partial123","name":"k1","group":null,"labels":{},"state":"active","enabled":true,"created_at":10,"expires_at":null,"token":"`+secretToken+`"}`)
		case "PATCH /api/v1/admin/keys/vk_partial123":
			// Simulate failure disabling newly minted key (partial create).
			w.WriteHeader(http.StatusInternalServerError)
			_, _ = io.WriteString(w, `{"error":{"code":"internal"}}`)
		case "GET /api/v1/admin/keys/vk_partial123":
			w.Header().Set("ETag", `"vk_partial123.1"`)
			_, _ = io.WriteString(w, `{"id":"vk_partial123","name":"k1","group":null,"labels":{},"state":"active","enabled":true,"created_at":10,"expires_at":null}`)
		case "DELETE /api/v1/admin/keys/vk_partial123":
			// Simulate rollback failure so the key remains live on the gateway.
			w.WriteHeader(http.StatusInternalServerError)
			_, _ = io.WriteString(w, `{"error":{"code":"internal"}}`)
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
			w.WriteHeader(http.StatusBadRequest)
		}
	}))
	defer gateway.Close()

	ctx := context.Background()
	server := configuredTestServer(t, gateway.URL)
	urn := string(resource.NewURN("stack", "proj", "", "busbar:index/virtualKey:VirtualKey", "k1"))

	inputs, err := plugin.MarshalProperties(resource.PropertyMap{
		"name":    resource.NewStringProperty("k1"),
		"enabled": resource.NewBoolProperty(false),
	}, plugin.MarshalOptions{KeepSecrets: true})
	if err != nil {
		t.Fatal(err)
	}

	_, err = server.Create(ctx, &pulumirpc.CreateRequest{Urn: urn, Properties: inputs})
	if err == nil {
		t.Fatal("expected partial create error, got nil")
	}
	msg := err.Error()
	if !strings.Contains(msg, "vk_partial123") {
		t.Fatalf("error does not contain minted key ID vk_partial123:\n%s", msg)
	}
	if !strings.Contains(msg, "pulumi import") || !strings.Contains(msg, "DELETE /api/v1/admin/keys/vk_partial123") {
		t.Fatalf("error does not contain cleanup/import instructions:\n%s", msg)
	}
	if strings.Contains(msg, secretToken) {
		t.Fatalf("error leaked secret token:\n%s", msg)
	}
}
