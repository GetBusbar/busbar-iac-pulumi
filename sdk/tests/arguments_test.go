package sdktests

import (
	"context"
	"fmt"
	"reflect"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	"github.com/getbusbar/pulumi-busbar/sdk/go/busbar"
	"github.com/pulumi/pulumi/sdk/v3/go/common/resource"
	"github.com/pulumi/pulumi/sdk/v3/go/pulumi"
	"github.com/pulumi/pulumi/sdk/v3/go/pulumi/internals"
)

type argumentMocks struct{}

func (argumentMocks) Call(args pulumi.MockCallArgs) (resource.PropertyMap, error) {
	return args.Args, nil
}

func (argumentMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	return args.Name, args.Inputs, nil
}

func TestConstructorsPreserveSharedArguments(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		providerArgs := &busbar.ProviderArgs{Token: pulumi.StringPtr("test-token"), ClientKeyPem: pulumi.StringPtr("test-key")}
		originalProvider := *providerArgs
		configArgs := &busbar.ConfigArgs{Document: pulumi.String(`{"config":{}}`)}
		originalConfig := *configArgs
		options := make([]pulumi.ResourceOption, 1, 4)
		options[0] = pulumi.Protect(true)
		errors := make(chan error, 4)
		var group sync.WaitGroup
		for i := 0; i < 2; i++ {
			group.Add(1)
			go func(i int) {
				defer group.Done()
				_, err := busbar.NewProvider(ctx, fmt.Sprintf("provider-%d", i), providerArgs, options...)
				errors <- err
				_, err = busbar.NewConfig(ctx, fmt.Sprintf("config-%d", i), configArgs, options...)
				errors <- err
			}(i)
		}
		group.Wait()
		close(errors)
		for err := range errors {
			if err != nil {
				return err
			}
		}
		if !reflect.DeepEqual(*providerArgs, originalProvider) || !reflect.DeepEqual(*configArgs, originalConfig) {
			return fmt.Errorf("constructors mutated shared arguments")
		}
		for _, option := range options[len(options):cap(options)] {
			if option != nil {
				return fmt.Errorf("constructors mutated the caller's option backing array")
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", argumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

type budgetMocks struct {
	argumentMocks
	registrations atomic.Int32
}

func (m *budgetMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if args.TypeToken == "busbar:index/virtualKey:VirtualKey" {
		secrets := args.RegisterRPC.GetAdditionalSecretOutputs()
		if !slices.Contains(secrets, "issuedSecret") || !slices.Contains(secrets, "token") {
			return "", nil, fmt.Errorf("virtual key additional secret outputs = %v, want issuedSecret and token", secrets)
		}
	}
	if args.Name == "grouped" {
		m.registrations.Add(1)
		if args.TypeToken != "busbar:index/virtualKey:VirtualKey" {
			return "", nil, fmt.Errorf("unexpected virtual key resource type %q", args.TypeToken)
		}
		group, ok := args.Inputs["group"]
		if !ok || !group.IsString() || group.StringValue() != "platform" {
			return "", nil, fmt.Errorf("group did not reach the resource registration")
		}
	}
	return args.Name, args.Inputs, nil
}

func TestVirtualKeyGroupSerialization(t *testing.T) {
	mocks := &budgetMocks{}
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		_, err := busbar.NewVirtualKey(ctx, "grouped", &busbar.VirtualKeyArgs{Group: pulumi.StringPtr("platform")})
		return err
	}, pulumi.WithMocks("project", "stack", mocks))
	if err != nil {
		t.Fatal(err)
	}
	if count := mocks.registrations.Load(); count != 1 {
		t.Fatalf("got %d grouped registrations, want 1", count)
	}
}

func TestResourceCollectionOutputErrors(t *testing.T) {
	ctx := context.Background()
	for _, test := range []struct {
		name string
		out  pulumi.Output
		want string
	}{
		{"Config negative index", busbar.ConfigArray{}.ToConfigArrayOutput().Index(pulumi.Int(-1)), "index -1 out of bounds"},
		{"Config upper bound", busbar.ConfigArray{}.ToConfigArrayOutput().Index(pulumi.Int(0)), "index 0 out of bounds"},
		{"Config nil array element", busbar.ConfigArray{nil}.ToConfigArrayOutput().Index(pulumi.Int(0)), "Config array has nil resource at index 0"},
		{"Config missing key", busbar.ConfigMap{}.ToConfigMapOutput().MapIndex(pulumi.String("missing")), `no resource for key "missing"`},
		{"Config nil entry", busbar.ConfigMap{"empty": nil}.ToConfigMapOutput().MapIndex(pulumi.String("empty")), `no resource for key "empty"`},
		{"Hook negative index", busbar.HookArray{}.ToHookArrayOutput().Index(pulumi.Int(-1)), "index -1 out of bounds"},
		{"Hook upper bound", busbar.HookArray{}.ToHookArrayOutput().Index(pulumi.Int(0)), "index 0 out of bounds"},
		{"Hook nil array element", busbar.HookArray{nil}.ToHookArrayOutput().Index(pulumi.Int(0)), "Hook array has nil resource at index 0"},
		{"Hook missing key", busbar.HookMap{}.ToHookMapOutput().MapIndex(pulumi.String("missing")), `no resource for key "missing"`},
		{"Hook nil entry", busbar.HookMap{"empty": nil}.ToHookMapOutput().MapIndex(pulumi.String("empty")), `no resource for key "empty"`},
		{"VirtualKey negative index", busbar.VirtualKeyArray{}.ToVirtualKeyArrayOutput().Index(pulumi.Int(-1)), "index -1 out of bounds"},
		{"VirtualKey upper bound", busbar.VirtualKeyArray{}.ToVirtualKeyArrayOutput().Index(pulumi.Int(0)), "index 0 out of bounds"},
		{"VirtualKey nil array element", busbar.VirtualKeyArray{nil}.ToVirtualKeyArrayOutput().Index(pulumi.Int(0)), "VirtualKey array has nil resource at index 0"},
		{"VirtualKey missing key", busbar.VirtualKeyMap{}.ToVirtualKeyMapOutput().MapIndex(pulumi.String("missing")), `no resource for key "missing"`},
		{"VirtualKey nil entry", busbar.VirtualKeyMap{"empty": nil}.ToVirtualKeyMapOutput().MapIndex(pulumi.String("empty")), `no resource for key "empty"`},
	} {
		t.Run(test.name, func(t *testing.T) {
			_, err := internals.UnsafeAwaitOutput(ctx, test.out)
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("got error %v, want %q", err, test.want)
			}
		})
	}
}

const hookSettings = `{"token":"hook-secret"}`

type hookArgumentMocks struct {
	argumentMocks
	expectProtect bool
}

func (m hookArgumentMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if args.TypeToken == "busbar:index/hook:Hook" {
		settings, ok := args.Inputs["settings"]
		if !ok || !settings.IsSecret() || !settings.SecretValue().Element.IsString() ||
			settings.SecretValue().Element.StringValue() != hookSettings {
			return "", nil, fmt.Errorf("hook settings must reach registration unchanged and secret")
		}
		secretOutput := false
		for _, name := range args.RegisterRPC.GetAdditionalSecretOutputs() {
			secretOutput = secretOutput || name == "settings"
		}
		if !secretOutput || (m.expectProtect && !args.RegisterRPC.GetProtect()) {
			return "", nil, fmt.Errorf("hook registration lost required resource options")
		}
	}
	return args.Name, args.Inputs, nil
}

func newHookArguments() *busbar.HookArgs {
	return &busbar.HookArgs{
		Kind:     pulumi.String("gate"),
		Module:   pulumi.String("test-hook"),
		Settings: pulumi.StringPtr(hookSettings),
	}
}

func TestHookConstructorsPreserveSharedArguments(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		args := newHookArguments()
		original := *args
		for i := 0; i < 2; i++ {
			if _, err := busbar.NewHook(ctx, fmt.Sprintf("hook-reused-%d", i), args); err != nil {
				return err
			}
		}
		errors := make(chan error, 2)
		var group sync.WaitGroup
		for i := 0; i < 2; i++ {
			group.Add(1)
			go func(i int) {
				defer group.Done()
				_, err := busbar.NewHook(ctx, fmt.Sprintf("hook-shared-%d", i), args)
				errors <- err
			}(i)
		}
		group.Wait()
		close(errors)
		for err := range errors {
			if err != nil {
				return err
			}
		}
		if !reflect.DeepEqual(*args, original) {
			return fmt.Errorf("Hook constructor mutated caller-owned arguments")
		}
		return nil
	}, pulumi.WithMocks("project", "stack", hookArgumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

func TestHookConstructorsPreserveOptionBackingArray(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		options := make([]pulumi.ResourceOption, 1, 4)
		options[0] = pulumi.Protect(true)
		for i := 0; i < 2; i++ {
			if _, err := busbar.NewHook(ctx, fmt.Sprintf("hook-options-reused-%d", i), newHookArguments(), options...); err != nil {
				return err
			}
		}
		errors := make(chan error, 2)
		var group sync.WaitGroup
		for i := 0; i < 2; i++ {
			group.Add(1)
			go func(i int) {
				defer group.Done()
				_, err := busbar.NewHook(ctx, fmt.Sprintf("hook-options-shared-%d", i), newHookArguments(), options...)
				errors <- err
			}(i)
		}
		group.Wait()
		close(errors)
		for err := range errors {
			if err != nil {
				return err
			}
		}
		for i, option := range options[len(options):cap(options)] {
			if option != nil {
				return fmt.Errorf("Hook constructor mutated caller option backing array at %d", len(options)+i)
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", hookArgumentMocks{expectProtect: true}))
	if err != nil {
		t.Fatal(err)
	}
}

type virtualKeyArgumentMocks struct {
	argumentMocks
}

func (virtualKeyArgumentMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if args.TypeToken == "busbar:index/virtualKey:VirtualKey" {
		secrets := args.RegisterRPC.GetAdditionalSecretOutputs()
		if !slices.Contains(secrets, "issuedSecret") || !slices.Contains(secrets, "token") {
			return "", nil, fmt.Errorf("virtual key additional secret outputs = %v, want issuedSecret and token", secrets)
		}
	}
	return args.Name, args.Inputs, nil
}

func TestVirtualKeyConstructorsPreserveOptionBackingArray(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		options := make([]pulumi.ResourceOption, 1, 4)
		options[0] = pulumi.Protect(true)
		args := &busbar.VirtualKeyArgs{Name: pulumi.StringPtr("shared-key")}
		original := *args
		for i := 0; i < 2; i++ {
			if _, err := busbar.NewVirtualKey(ctx, fmt.Sprintf("key-options-%d", i), args, options...); err != nil {
				return err
			}
		}
		if !reflect.DeepEqual(*args, original) {
			return fmt.Errorf("VirtualKey constructor mutated caller-owned arguments")
		}
		for i, option := range options[len(options):cap(options)] {
			if option != nil {
				return fmt.Errorf("VirtualKey constructor mutated caller option backing array at %d", len(options)+i)
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", virtualKeyArgumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

type virtualKeyNameMocks struct {
	argumentMocks
	names sync.Map
}

func (m *virtualKeyNameMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if name := args.Inputs["name"]; args.TypeToken == "busbar:index/virtualKey:VirtualKey" && name.IsString() {
		m.names.Store(args.Name, name.StringValue())
	}
	return args.Name, args.Inputs, nil
}

func TestVirtualKeyConstructorSnapshotsReusedArguments(t *testing.T) {
	mocks := &virtualKeyNameMocks{}
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		args := &busbar.VirtualKeyArgs{}
		for i := 0; i < 8; i++ {
			// Reuse and mutate one args value right after each constructor returns.
			args.Name = pulumi.StringPtr(fmt.Sprintf("team-%d", i))
			if _, err := busbar.NewVirtualKey(ctx, fmt.Sprintf("reused-key-%d", i), args); err != nil {
				return err
			}
		}
		args.Name = pulumi.StringPtr("mutated")
		return nil
	}, pulumi.WithMocks("project", "stack", mocks))
	if err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 8; i++ {
		got, _ := mocks.names.Load(fmt.Sprintf("reused-key-%d", i))
		if want := fmt.Sprintf("team-%d", i); got != want {
			t.Fatalf("reused-key-%d registered name %v, want %q", i, got, want)
		}
	}
}

func TestConstructorsSnapshotReusedCollections(t *testing.T) {
	for _, form := range []string{"value", "pointer"} {
		t.Run(form, func(t *testing.T) {
			pools := pulumi.StringArray{pulumi.String("smart")}
			labels := pulumi.StringMap{"team": pulumi.String("platform")}
			phase := pulumi.StringArray{pulumi.String("request")}
			keyArgs := &busbar.VirtualKeyArgs{AllowedPools: pools, Labels: labels}
			hookArgs := newHookArguments()
			hookArgs.Phase = phase
			if form == "pointer" {
				keyArgs.AllowedPools, keyArgs.Labels, hookArgs.Phase = &pools, &labels, &phase
			}
			key, hook := registeredCollections(t, keyArgs, hookArgs)
			if form == "pointer" && (keyArgs.AllowedPools != &pools || keyArgs.Labels != &labels || hookArgs.Phase != &phase) {
				t.Fatal("constructors replaced caller-owned collection pointers")
			}
			pools[0] = pulumi.String("*")
			labels["team"] = pulumi.String("other")
			phase[0] = pulumi.String("response")
			if !reflect.DeepEqual(key.AllowedPools, pulumi.StringArray{pulumi.String("smart")}) {
				t.Errorf("registered allowed pools changed to %v", key.AllowedPools)
			}
			if !reflect.DeepEqual(key.Labels, pulumi.StringMap{"team": pulumi.String("platform")}) {
				t.Errorf("registered labels changed to %v", key.Labels)
			}
			if !reflect.DeepEqual(hook.Phase, pulumi.StringArray{pulumi.String("request")}) {
				t.Errorf("registered phase changed to %v", hook.Phase)
			}
		})
	}
}

func TestConstructorsOmitNilCollectionPointers(t *testing.T) {
	keyArgs := &busbar.VirtualKeyArgs{AllowedPools: (*pulumi.StringArray)(nil), Labels: (*pulumi.StringMap)(nil)}
	hookArgs := newHookArguments()
	hookArgs.Phase = (*pulumi.StringArray)(nil)
	key, hook := registeredCollections(t, keyArgs, hookArgs)
	if key.AllowedPools != nil || key.Labels != nil || hook.Phase != nil {
		t.Error("typed nil collections should be omitted")
	}
}

func registeredCollections(t *testing.T, keyArgs *busbar.VirtualKeyArgs, hookArgs *busbar.HookArgs) (*busbar.VirtualKeyArgs, *busbar.HookArgs) {
	t.Helper()
	var key *busbar.VirtualKeyArgs
	var hook *busbar.HookArgs
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		// Retain the registration inputs so mutation never races Pulumi's readers.
		observe := pulumi.Transformations([]pulumi.ResourceTransformation{
			func(args *pulumi.ResourceTransformationArgs) *pulumi.ResourceTransformationResult {
				switch props := args.Props.(type) {
				case *busbar.VirtualKeyArgs:
					key = props
				case *busbar.HookArgs:
					hook = props
				}
				return nil
			},
		})
		if _, err := busbar.NewVirtualKey(ctx, "key", keyArgs, observe); err != nil {
			return err
		}
		_, err := busbar.NewHook(ctx, "hook", hookArgs, observe)
		return err
	}, pulumi.WithMocks("project", "stack", argumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
	if key == nil || hook == nil {
		t.Fatal("missing constructor registration inputs")
	}
	return key, hook
}

type readSecretMocks struct{ argumentMocks }

func (readSecretMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	checkSecret := func(key resource.PropertyKey, want string) error {
		v, ok := args.Inputs[key]
		if !ok || !v.IsSecret() || !v.SecretValue().Element.IsString() || v.SecretValue().Element.StringValue() != want {
			return fmt.Errorf("%s input %q must be secret with value %q, got %#v", args.TypeToken, key, want, v)
		}
		return nil
	}
	switch args.TypeToken {
	case "busbar:index/virtualKey:VirtualKey":
		if err := checkSecret("token", "vk-bearer"); err != nil {
			return "", nil, err
		}
		if err := checkSecret("issuedSecret", "issued-secret"); err != nil {
			return "", nil, err
		}
		return args.ID, resource.NewPropertyMapFromMap(map[string]interface{}{
			"token":        "vk-bearer",
			"issuedSecret": "issued-secret",
		}), nil
	case "busbar:index/config:Config":
		if err := checkSecret("document", `{"config":{}}`); err != nil {
			return "", nil, err
		}
		return args.ID, resource.NewPropertyMapFromMap(map[string]interface{}{
			"document": `{"config":{}}`,
		}), nil
	case "busbar:index/hook:Hook":
		if err := checkSecret("settings", hookSettings); err != nil {
			return "", nil, err
		}
		return args.ID, resource.NewPropertyMapFromMap(map[string]interface{}{
			"settings": hookSettings,
		}), nil
	}
	return args.ID, args.Inputs, nil
}

func TestGetResourcesMarkSecretInputsAndOutputsWithoutMutatingCaller(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		options := make([]pulumi.ResourceOption, 1, 4)
		options[0] = pulumi.Protect(true)

		vkState := &busbar.VirtualKeyState{
			Token:        pulumi.StringPtr("vk-bearer"),
			IssuedSecret: pulumi.StringPtr("issued-secret"),
		}
		origVK := *vkState
		vk, err := busbar.GetVirtualKey(ctx, "existing-key", pulumi.ID("vk_1"), vkState, options...)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(*vkState, origVK) {
			return fmt.Errorf("GetVirtualKey mutated caller state")
		}
		for _, out := range []pulumi.Output{vk.Token, vk.IssuedSecret} {
			res, err := internals.UnsafeAwaitOutput(context.Background(), out)
			if err != nil {
				return err
			}
			if !res.Secret {
				return fmt.Errorf("GetVirtualKey output was not secret: %#v", res)
			}
		}

		cfgState := &busbar.ConfigState{Document: pulumi.StringPtr(`{"config":{}}`)}
		origCfg := *cfgState
		cfg, err := busbar.GetConfig(ctx, "existing-cfg", pulumi.ID("config"), cfgState, options...)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(*cfgState, origCfg) {
			return fmt.Errorf("GetConfig mutated caller state")
		}
		res, err := internals.UnsafeAwaitOutput(context.Background(), cfg.Document)
		if err != nil {
			return err
		}
		if !res.Secret {
			return fmt.Errorf("GetConfig document output was not secret")
		}

		hookState := &busbar.HookState{Settings: pulumi.StringPtr(hookSettings)}
		origHook := *hookState
		hk, err := busbar.GetHook(ctx, "existing-hook", pulumi.ID("ranker"), hookState, options...)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(*hookState, origHook) {
			return fmt.Errorf("GetHook mutated caller state")
		}
		res, err = internals.UnsafeAwaitOutput(context.Background(), hk.Settings)
		if err != nil {
			return err
		}
		if !res.Secret {
			return fmt.Errorf("GetHook settings output was not secret")
		}

		for i, option := range options[len(options):cap(options)] {
			if option != nil {
				return fmt.Errorf("Get* mutated caller option backing array at %d", len(options)+i)
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", readSecretMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

func TestGetHookReadsUnsetOnEmptyAsNil(t *testing.T) {
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		hook, err := busbar.GetHook(ctx, "existing-hook", pulumi.ID("ranker"), nil)
		if err != nil {
			return err
		}
		var onEmpty pulumi.StringPtrOutput = hook.OnEmpty
		result, err := internals.UnsafeAwaitOutput(context.Background(), onEmpty)
		if err != nil {
			return err
		}
		if !result.Known || (result.Value != nil && result.Value != (*string)(nil)) {
			return fmt.Errorf("GetHook onEmpty = %#v, want known nil", result)
		}
		return nil
	}, pulumi.WithMocks("project", "stack", argumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

func TestGetResourcesApplyPackageDefaultsAndCallerOverrides(t *testing.T) {
	const defaultURL = "github://api.github.com/getbusbar"
	const overrideURL = "https://plugins.example.test"
	const overrideVersion = "9.8.7"

	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		// Observe the options Pulumi receives before its monitor handles plugin selection.
		var observed *pulumi.ResourceOptions
		var observeErr error
		observe := pulumi.Transformations([]pulumi.ResourceTransformation{
			func(args *pulumi.ResourceTransformationArgs) *pulumi.ResourceTransformationResult {
				observed, observeErr = pulumi.NewResourceOptions(args.Opts...)
				return nil
			},
		})
		if _, err := busbar.NewHook(ctx, "new-hook", newHookArguments(), observe); err != nil {
			return err
		}
		if observed == nil || observeErr != nil {
			return fmt.Errorf("could not inspect constructor options: %v", observeErr)
		}
		// The constructor supplies the stamped package version, or an empty version in source builds.
		defaultVersion := observed.Version
		id := pulumi.ID("existing")
		for _, lookup := range []struct {
			name string
			read func(...pulumi.ResourceOption) error
		}{
			{"virtual-key", func(opts ...pulumi.ResourceOption) error {
				_, err := busbar.GetVirtualKey(ctx, "virtual-key", id, nil, opts...)
				return err
			}},
			{"config", func(opts ...pulumi.ResourceOption) error {
				_, err := busbar.GetConfig(ctx, "config", id, nil, opts...)
				return err
			}},
			{"hook", func(opts ...pulumi.ResourceOption) error {
				_, err := busbar.GetHook(ctx, "hook", id, nil, opts...)
				return err
			}},
		} {
			for _, test := range []struct {
				version string
				url     string
				opts    []pulumi.ResourceOption
			}{
				{defaultVersion, defaultURL, []pulumi.ResourceOption{observe}},
				{overrideVersion, overrideURL, []pulumi.ResourceOption{
					observe, pulumi.Version(overrideVersion), pulumi.PluginDownloadURL(overrideURL),
				}},
			} {
				observed, observeErr = nil, nil
				if err := lookup.read(test.opts...); err != nil {
					return err
				}
				if observed == nil || observeErr != nil {
					return fmt.Errorf("could not inspect %s read options: %v", lookup.name, observeErr)
				}
				if observed.Version != test.version || observed.PluginDownloadURL != test.url {
					return fmt.Errorf("%s read plugin version/URL = %q/%q, want %q/%q",
						lookup.name, observed.Version, observed.PluginDownloadURL, test.version, test.url)
				}
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", argumentMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

type redactedReadMocks struct{ argumentMocks }

func (redactedReadMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if args.Name == "managed-config" {
		document := args.Inputs["document"]
		if !document.IsSecret() || !document.SecretValue().Element.IsString() ||
			document.SecretValue().Element.StringValue() != `{"config":{}}` {
			return "", nil, fmt.Errorf("NewConfig did not register the document as a secret input")
		}
		if !slices.Contains(args.RegisterRPC.GetAdditionalSecretOutputs(), "document") {
			return "", nil, fmt.Errorf("NewConfig did not mark document as a secret output")
		}
		return args.Name, args.Inputs, nil
	}
	return args.ID, nil, nil
}

func TestRedactedResourceReadbackAndManagedConfig(t *testing.T) {
	document := `{"config":{}}`
	err := pulumi.RunErr(func(ctx *pulumi.Context) error {
		hook, err := busbar.GetHook(ctx, "redacted-hook", pulumi.ID("ranker"), nil)
		if err != nil {
			return err
		}
		readConfig, err := busbar.GetConfig(ctx, "redacted-config", pulumi.ID("config"), nil)
		if err != nil {
			return err
		}
		managedConfig, err := busbar.NewConfig(ctx, "managed-config", &busbar.ConfigArgs{Document: pulumi.String(document)})
		if err != nil {
			return err
		}
		for _, test := range []struct {
			name string
			out  pulumi.StringPtrOutput
			want *string
		}{
			{"GetHook settings", hook.Settings, nil},
			{"GetConfig document", readConfig.Document, nil},
			{"NewConfig document", managedConfig.Document, &document},
		} {
			result, err := internals.UnsafeAwaitOutput(context.Background(), test.out)
			if err != nil {
				return err
			}
			value, isStringPtr := result.Value.(*string)
			if !result.Known || !result.Secret || (result.Value != nil && !isStringPtr) ||
				!reflect.DeepEqual(value, test.want) {
				return fmt.Errorf("%s = %#v, want known secret with value %v", test.name, result, test.want)
			}
		}
		return nil
	}, pulumi.WithMocks("project", "stack", redactedReadMocks{}))
	if err != nil {
		t.Fatal(err)
	}
}

type providerSecretMocks struct {
	argumentMocks
	want          map[resource.PropertyKey]string
	registrations *atomic.Int32
}

func (m providerSecretMocks) NewResource(args pulumi.MockResourceArgs) (string, resource.PropertyMap, error) {
	if args.TypeToken == "pulumi:providers:busbar" {
		m.registrations.Add(1)
		for key, want := range m.want {
			v, ok := args.Inputs[key]
			if !ok || !v.IsSecret() || !v.SecretValue().Element.IsString() || v.SecretValue().Element.StringValue() != want {
				return "", nil, fmt.Errorf("provider input %q must be secret with value %q, got %#v", key, want, v)
			}
		}
	}
	return args.Name, args.Inputs, nil
}

func TestProviderRegistersCredentialsAsSecrets(t *testing.T) {
	for _, test := range []struct {
		name string
		env  string
		args *busbar.ProviderArgs
		want map[resource.PropertyKey]string
	}{
		{
			"explicit", "ambient-token",
			&busbar.ProviderArgs{Token: pulumi.StringPtr("explicit-token"), ClientKeyPem: pulumi.StringPtr("client-key")},
			map[resource.PropertyKey]string{"token": "explicit-token", "clientKeyPem": "client-key"},
		},
		{
			"environment", "environment-token", nil,
			map[resource.PropertyKey]string{"token": "environment-token"},
		},
	} {
		t.Run(test.name, func(t *testing.T) {
			t.Setenv("BUSBAR_ADMIN_TOKEN", test.env)
			mocks := providerSecretMocks{want: test.want, registrations: &atomic.Int32{}}
			err := pulumi.RunErr(func(ctx *pulumi.Context) error {
				_, err := busbar.NewProvider(ctx, "provider", test.args)
				return err
			}, pulumi.WithMocks("project", "stack", mocks))
			if err != nil {
				t.Fatal(err)
			}
			if count := mocks.registrations.Load(); count != 1 {
				t.Fatalf("got %d provider registrations, want 1", count)
			}
		})
	}
}
