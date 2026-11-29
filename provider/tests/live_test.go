package tests

// Live integration of the bridged provider: the pulumi CLI drives a Pulumi YAML program through
// up (create), up (update), refresh, preview (no drift), import and destroy against the gateway
// TestMain booted, and every step asserts on the gateway's own state through the admin API.
// Gated on BUSBAR_ACC; it needs PULUMI_BIN and the built pulumi-resource-busbar on PATH.

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

const programV1 = `name: busbar-live
runtime: yaml
resources:
  key:
    type: busbar:index/virtualKey:VirtualKey
    properties:
      name: pulumi-live-key
      allowedPools: ["*"]
  hook:
    type: busbar:index/hook:Hook
    properties:
      name: pulumi-live-hook
      kind: gate
      module: ${hookModule}
      timeoutMs: 50
      priority: 3
      settings: '{"url":"https://pulumi-live.example.com/gate"}'
outputs:
  keyId: ${key.id}
`

const programV2 = `name: busbar-live
runtime: yaml
resources:
  key:
    type: busbar:index/virtualKey:VirtualKey
    properties:
      name: pulumi-live-key
      allowedPools: ["*"]
      enabled: false
  hook:
    type: busbar:index/hook:Hook
    properties:
      name: pulumi-live-hook
      kind: gate
      module: ${hookModule}
      timeoutMs: 120
      priority: 9
      onError: reject
      settings: '{"url":"https://pulumi-live.example.com/gate-v2"}'
outputs:
  keyId: ${key.id}
`

type stack struct {
	t   *testing.T
	dir string
	env []string
}

func (s *stack) pulumi(args ...string) string {
	s.t.Helper()
	cmd := exec.Command(os.Getenv("PULUMI_BIN"), append(args, "--non-interactive")...)
	cmd.Dir = s.dir
	cmd.Env = s.env
	var out bytes.Buffer
	cmd.Stdout, cmd.Stderr = &out, &out
	if err := cmd.Run(); err != nil {
		s.t.Fatalf("pulumi %s: %v\n%s", strings.Join(args, " "), err, out.String())
	}
	return out.String()
}

func (s *stack) program(text string) {
	s.t.Helper()
	text = strings.ReplaceAll(text, "${hookModule}", os.Getenv("BUSBAR_TEST_HOOK_MODULE"))
	if err := os.WriteFile(filepath.Join(s.dir, "Pulumi.yaml"), []byte(text), 0o600); err != nil {
		s.t.Fatal(err)
	}
}

func (s *stack) output(name string) string {
	s.t.Helper()
	var outputs map[string]any
	if err := json.Unmarshal([]byte(s.pulumi("stack", "output", "--json")), &outputs); err != nil {
		s.t.Fatalf("stack outputs: %v", err)
	}
	value, ok := outputs[name].(string)
	if !ok || value == "" {
		s.t.Fatalf("stack output %s missing: %v", name, outputs)
	}
	return value
}

// gateway asserts the admin API holds the wanted members for one resource.
func gateway(t *testing.T, path string, want map[string]string) {
	t.Helper()
	var view map[string]any
	status, err := adminGet(path, &view)
	if err != nil || status != http.StatusOK {
		t.Fatalf("gateway GET %s: HTTP %d, %v", path, status, err)
	}
	for member, value := range want {
		if got, ok := view[member]; !ok || fmt.Sprint(got) != value {
			t.Fatalf("gateway %s: %s = %v, want %s", path, member, view[member], value)
		}
	}
}

// gone asserts a destroyed resource is absent (404) or, for a key, tombstoned.
func gone(t *testing.T, path string) {
	t.Helper()
	var view map[string]any
	status, err := adminGet(path, &view)
	if err != nil {
		t.Fatal(err)
	}
	if status == http.StatusNotFound || (status == http.StatusOK && view["state"] == "tombstoned") {
		return
	}
	t.Fatalf("gateway %s still present after destroy (HTTP %d)", path, status)
}

func mintKey(t *testing.T, name string) string {
	t.Helper()
	body, _ := json.Marshal(map[string]any{"name": name, "allowed_pools": []string{"*"}})
	req, _ := http.NewRequest(http.MethodPost, strings.TrimRight(os.Getenv(envEndpoint), "/")+adminPrefix+"/keys", bytes.NewReader(body))
	req.Header.Set("Authorization", "Bearer "+os.Getenv(envToken))
	req.Header.Set("Content-Type", "application/json")
	resp, err := (&http.Client{Timeout: 10 * time.Second}).Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var view struct {
		ID string `json:"id"`
	}
	if resp.StatusCode != http.StatusCreated || json.NewDecoder(resp.Body).Decode(&view) != nil || view.ID == "" {
		t.Fatalf("mint key out of band: HTTP %d", resp.StatusCode)
	}
	return view.ID
}

func TestLiveLifecycle(t *testing.T) {
	if os.Getenv(envAcc) == "" {
		t.Skip("BUSBAR_ACC is not set: live integration runs in CI's integration job")
	}
	for _, name := range []string{"PULUMI_BIN", envEndpoint, envToken, "BUSBAR_TEST_HOOK_MODULE"} {
		if os.Getenv(name) == "" {
			t.Fatalf("%s must be set for live integration", name)
		}
	}
	home := t.TempDir()
	s := &stack{t: t, dir: t.TempDir(), env: append(os.Environ(),
		"PULUMI_HOME="+filepath.Join(home, "home"),
		"PULUMI_BACKEND_URL=file://"+filepath.Join(home, "state"),
		"PULUMI_CONFIG_PASSPHRASE=live-integration",
		"PULUMI_SKIP_UPDATE_CHECK=true",
		"PULUMI_DISABLE_AUTOMATIC_PLUGIN_ACQUISITION=true",
	)}
	if err := os.MkdirAll(filepath.Join(home, "state"), 0o700); err != nil {
		t.Fatal(err)
	}
	s.program(programV1)
	s.pulumi("stack", "init", "live")
	s.pulumi("config", "set", "busbar:endpoint", os.Getenv(envEndpoint))
	s.pulumi("config", "set", "--secret", "busbar:token", os.Getenv(envToken))

	// Create.
	s.pulumi("up", "--yes", "--skip-preview")
	keyID := s.output("keyId")
	gateway(t, "/keys/"+url.PathEscape(keyID), map[string]string{"name": "pulumi-live-key", "enabled": "true", "state": "active"})
	gateway(t, "/hooks/pulumi-live-hook", map[string]string{"kind": "gate", "timeout_ms": "50", "priority": "3"})

	// Update in place: the key keeps its id.
	s.program(programV2)
	s.pulumi("up", "--yes", "--skip-preview")
	if again := s.output("keyId"); again != keyID {
		t.Fatalf("key replaced on update: %s -> %s", keyID, again)
	}
	gateway(t, "/keys/"+url.PathEscape(keyID), map[string]string{"enabled": "false", "state": "disabled"})
	gateway(t, "/hooks/pulumi-live-hook", map[string]string{"timeout_ms": "120", "priority": "9", "on_error": "reject"})

	// Read: refresh agrees with the gateway, and the program shows no drift.
	s.pulumi("refresh", "--yes", "--skip-preview")
	s.pulumi("preview", "--expect-no-changes")

	// Import a key minted outside Pulumi.
	imported := mintKey(t, "pulumi-live-imported")
	s.pulumi("import", "busbar:index/virtualKey:VirtualKey", "imported", imported, "--yes", "--protect=false")
	if state := s.pulumi("stack", "export"); !strings.Contains(state, imported) {
		t.Fatalf("imported key %s is not in the stack state", imported)
	}

	// Delete: destroy removes everything the stack holds, the imported key included.
	s.pulumi("destroy", "--yes", "--skip-preview")
	gone(t, "/keys/"+url.PathEscape(keyID))
	gone(t, "/keys/"+url.PathEscape(imported))
	gone(t, "/hooks/pulumi-live-hook")
	s.pulumi("stack", "rm", "--yes")
}
