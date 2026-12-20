//! Post-processing must fail loudly when generated code no longer matches its anchors.

mod common;

use common::*;
use sdk_tool::prepare::{prepare_go, prepare_nodejs, prepare_python};
use std::path::{Path, PathBuf};

type Step = fn(&Path) -> Result<(), String>;

const SDKS: [(&str, Step); 3] = [
    ("sdk/go", prepare_go),
    ("sdk/nodejs", prepare_nodejs),
    ("sdk/python", prepare_python),
];

fn copy(temporary: &TempDir, relative: &str) -> PathBuf {
    let destination = temporary.path().join(relative);
    copy_tree(
        &root().join(relative),
        &destination,
        &["node_modules", "bin", "__pycache__"],
    );
    destination
}

#[test]
fn committed_sdks_are_already_prepared() {
    for (relative, step) in SDKS {
        let temporary = temp();
        let directory = copy(&temporary, relative);
        let before = snapshot(&directory);
        step(&directory).unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert!(
            before == snapshot(&directory),
            "{relative} changed when prepared again"
        );
    }
}

type Edits = Vec<(String, Vec<(String, String)>)>;

fn edit(prepared: &str, generated: &str) -> (String, String) {
    (prepared.to_string(), generated.to_string())
}

/// The committed SDK with selected edits undone to the generator's stock text.
fn regenerate(temporary: &TempDir, relative: &str, stock: &Edits) -> PathBuf {
    let directory = copy(temporary, relative);
    for (path, edits) in stock {
        let mut source = read(&directory.join(path));
        for (prepared, generated) in edits {
            assert!(
                source.contains(prepared.as_str()),
                "{path} lacks {prepared:?}"
            );
            source = source.replace(prepared.as_str(), generated);
        }
        write(&directory.join(path), &source);
    }
    directory
}

fn go_stock() -> Edits {
    let mut go: Edits = vec![(
        "busbar/config/config.go".to_string(),
        vec![
            edit(
                "func GetClientKeyPem(ctx *pulumi.Context) pulumi.StringOutput {",
                "func GetClientKeyPem(ctx *pulumi.Context) string {",
            ),
            edit(
                "config.GetSecret(ctx, \"busbar:clientKeyPem\")",
                "config.Get(ctx, \"busbar:clientKeyPem\")",
            ),
            edit(
                "func GetToken(ctx *pulumi.Context) pulumi.StringOutput {",
                "func GetToken(ctx *pulumi.Context) string {",
            ),
            edit(
                "config.TrySecret(ctx, \"busbar:token\")",
                "config.Try(ctx, \"busbar:token\")",
            ),
            edit(
                "return pulumi.ToSecret(value).(pulumi.StringOutput)",
                "return value",
            ),
        ],
    )];
    let copy_args = |filename: &str| {
        let source = read(&root().join("sdk/go/busbar").join(filename));
        let start = source
            .find("\tif args != nil {\n\t\targsCopy := *args\n")
            .unwrap();
        let end = source.find("\tif args == nil {").unwrap();
        edit(&source[start..end], "")
    };
    let copy_opts = edit(
        "opts = append(opts[:len(opts):len(opts)], secrets)",
        "opts = append(opts, secrets)",
    );
    go.push((
        "busbar/provider.go".to_string(),
        vec![copy_args("provider.go"), copy_opts.clone()],
    ));
    for (name, filename, module, get_secrets) in [
        (
            "Config",
            "config.go",
            "config",
            &[("Document", "document", "pulumi.StringPtrOutput")][..],
        ),
        (
            "Hook",
            "hook.go",
            "hook",
            &[("Settings", "settings", "pulumi.StringPtrOutput")][..],
        ),
        (
            "VirtualKey",
            "virtualKey.go",
            "virtualKey",
            &[
                ("IssuedSecret", "issuedSecret", "pulumi.StringPtrOutput"),
                ("Token", "token", "pulumi.StringPtrOutput"),
            ][..],
        ),
    ] {
        let mut wrap_fields = String::new();
        let mut wrap_outputs = String::new();
        let mut secret_names = String::new();
        for (field, key, out_type) in get_secrets {
            wrap_fields.push_str(&format!(
                "\t\tif state.{field} != nil {{\n\t\t\tstate.{field} = pulumi.ToSecret(state.{field}).(pulumi.StringPtrInput)\n\t\t}}\n"
            ));
            wrap_outputs.push_str(&format!(
                "\tresource.{field} = pulumi.ToSecret(resource.{field}).({out_type})\n"
            ));
            secret_names.push_str(&format!("\t\t\"{key}\",\n"));
        }
        let mut edits = vec![
            edit(
                &format!(
                    "func Get{name}(ctx *pulumi.Context,\n\tname string, id pulumi.IDInput, state *{name}State, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\tif state != nil {{\n\t\tstateCopy := *state\n\t\tstate = &stateCopy\n{wrap_fields}\t}}\n\tsecrets := pulumi.AdditionalSecretOutputs([]string{{\n{secret_names}\t}})\n\topts = append(opts[:len(opts):len(opts)], secrets)\n\topts = internal.PkgResourceDefaultOpts(opts)\n\tvar resource {name}\n"
                ),
                &format!(
                    "func Get{name}(ctx *pulumi.Context,\n\tname string, id pulumi.IDInput, state *{name}State, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\tvar resource {name}\n"
                ),
            ),
            edit(
                &format!(
                    "\terr := ctx.ReadResource(\"busbar:index/{module}:{name}\", name, id, state, &resource, opts...)\n\tif err != nil {{\n\t\treturn nil, err\n\t}}\n{wrap_outputs}\treturn &resource, nil\n"
                ),
                &format!(
                    "\terr := ctx.ReadResource(\"busbar:index/{module}:{name}\", name, id, state, &resource, opts...)\n\tif err != nil {{\n\t\treturn nil, err\n\t}}\n\treturn &resource, nil\n"
                ),
            ),
            copy_opts.clone(),
            copy_args(filename),
        ];
        edits.push(edit(
            &format!("{name}Array{{resource}} // resource is returned by New{name}."),
            &format!("{name}Array{{ {name}Args{{...}} }}"),
        ));
        edits.push(edit(
            &format!("{name}Map{{\"key\": resource}} // resource is returned by New{name}."),
            &format!("{name}Map{{ \"key\": {name}Args{{...}} }}"),
        ));
        edits.push(edit("\t\"fmt\"\n", ""));
        if matches!(name, "Hook" | "VirtualKey") {
            edits.push(edit("\t\"slices\"\n", ""));
        }
        if name == "VirtualKey" {
            edits.push(edit("\t\"maps\"\n", ""));
        }
        for (method, argument, lookup) in [
            ("Index", "i", format!("vs[0].([]*{name})[vs[1].(int)]")),
            (
                "MapIndex",
                "k",
                format!("vs[0].(map[string]*{name})[vs[1].(string)]"),
            ),
        ] {
            let path = root().join("sdk/go/busbar").join(filename);
            let source = read(&path);
            let signature = format!(") {method}(");
            let (_, function) = source.split_once(&signature).unwrap();
            let (_, callback) = function.split_once("\n\treturn ").unwrap();
            let (callback, _) = callback.split_once("\n\t}).").unwrap();
            edits.push(edit(
                callback,
                &format!(
                    "pulumi.All(o, {argument}).ApplyT(func(vs []interface{{}}) *{name} {{\n\t\treturn {lookup}"
                ),
            ));
        }
        go.push((format!("busbar/{filename}"), edits));
    }
    go
}

fn nodejs_stock() -> Edits {
    vec![
        (
            "config/vars.ts".to_string(),
            vec![
                edit(
                    "export declare const clientKeyPem: pulumi.Output<string> | undefined;",
                    "export declare const clientKeyPem: string | undefined;",
                ),
                edit(
                    "__config.getSecret(\"clientKeyPem\")",
                    "__config.get(\"clientKeyPem\")",
                ),
                edit(
                    "export declare const token: pulumi.Output<string> | undefined;",
                    "export declare const token: string | undefined;",
                ),
                edit(
                    "const value = __config.getSecret(\"token\");\n        if (value !== undefined) { return value; }\n        const env = utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");\n        return env === undefined ? undefined : pulumi.secret(env);",
                    "return __config.get(\"token\") ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");",
                ),
            ],
        ),
        (
            "provider.ts".to_string(),
            vec![
                edit(
                    "const token = args?.token ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");\n            resourceInputs[\"token\"] = token !== undefined ? pulumi.secret(token) : undefined;",
                    "resourceInputs[\"token\"] = (args?.token ? pulumi.secret(args.token) : undefined) ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");",
                ),
                node_args_secret("clientKeyPem"),
            ],
        ),
        (
            "config_.ts".to_string(),
            vec![
                node_get_guard("Config"),
                node_state_secret("document"),
                node_args_secret("document"),
            ],
        ),
        (
            "hook.ts".to_string(),
            vec![
                node_get_guard("Hook"),
                node_state_secret("settings"),
                node_args_secret("settings"),
            ],
        ),
        (
            "virtualKey.ts".to_string(),
            vec![
                node_get_guard("VirtualKey"),
                node_state_secret("issuedSecret"),
                node_state_secret("token"),
            ],
        ),
    ]
}

fn node_get_guard(class: &str) -> (String, String) {
    let lookup = format!("        return new {class}(name, <any>state, {{ ...opts, id: id }});");
    edit(
        &format!(
            "): {class} {{\n        if (!id) {{\n            throw new Error(\"{class}.get requires a non-empty id\");\n        }}\n{lookup}"
        ),
        &format!("): {class} {{\n{lookup}"),
    )
}

fn node_state_secret(key: &str) -> (String, String) {
    edit(
        &format!(
            "resourceInputs[\"{key}\"] = state?.{key} === undefined ? undefined : pulumi.secret(state.{key});"
        ),
        &format!("resourceInputs[\"{key}\"] = state?.{key};"),
    )
}

fn node_args_secret(key: &str) -> (String, String) {
    edit(
        &format!(
            "resourceInputs[\"{key}\"] = args?.{key} === undefined ? undefined : pulumi.secret(args.{key});"
        ),
        &format!(
            "resourceInputs[\"{key}\"] = args?.{key} ? pulumi.secret(args.{key}) : undefined;"
        ),
    )
}

fn python_stock() -> Edits {
    vec![
        (
            "pulumi_busbar/config/__init__.pyi".to_string(),
            vec![
                edit(
                    "client_key_pem: Optional[pulumi.Output[str]]",
                    "clientKeyPem: Optional[str]",
                ),
                edit(
                    "token: Optional[pulumi.Output[str]]",
                    "token: Optional[str]",
                ),
            ],
        ),
        (
            "pulumi_busbar/config/vars.py".to_string(),
            vec![
                edit(
                    "def client_key_pem(self) -> Optional[pulumi.Output[str]]:",
                    "def client_key_pem(self) -> Optional[str]:",
                ),
                edit(
                    "__config__.get_secret('clientKeyPem')",
                    "__config__.get('clientKeyPem')",
                ),
                edit(
                    "value = __config__.get('endpoint')\n        return _utilities.get_env('BUSBAR_ENDPOINT') if value is None else value",
                    "return __config__.get('endpoint') or _utilities.get_env('BUSBAR_ENDPOINT')",
                ),
                edit(
                    "def token(self) -> Optional[pulumi.Output[str]]:",
                    "def token(self) -> Optional[str]:",
                ),
                edit(
                    "value = __config__.get_secret('token')\n        if value is not None:\n            return value\n        value = _utilities.get_env('BUSBAR_ADMIN_TOKEN')\n        return pulumi.Output.secret(value) if value is not None else None",
                    "return __config__.get('token') or _utilities.get_env('BUSBAR_ADMIN_TOKEN')",
                ),
            ],
        ),
        (
            "pulumi_busbar/config_.py".to_string(),
            vec![edit(
                "\n        __props__.__dict__[\"document\"] = None if document is None else pulumi.Output.secret(document)\n",
                "\n        __props__.__dict__[\"document\"] = document\n",
            )],
        ),
        (
            "pulumi_busbar/hook.py".to_string(),
            vec![edit(
                "\n        __props__.__dict__[\"settings\"] = None if settings is None else pulumi.Output.secret(settings)\n",
                "\n        __props__.__dict__[\"settings\"] = settings\n",
            )],
        ),
        (
            "pulumi_busbar/virtual_key.py".to_string(),
            vec![
                edit(
                    "\n        __props__.__dict__[\"issued_secret\"] = None if issued_secret is None else pulumi.Output.secret(issued_secret)\n",
                    "\n        __props__.__dict__[\"issued_secret\"] = issued_secret\n",
                ),
                edit(
                    "\n        __props__.__dict__[\"token\"] = None if token is None else pulumi.Output.secret(token)\n",
                    "\n        __props__.__dict__[\"token\"] = token\n",
                ),
            ],
        ),
    ]
}

#[test]
fn rewrites_apply_to_generator_output() {
    for ((relative, step), stock) in
        SDKS.into_iter()
            .zip([go_stock(), nodejs_stock(), python_stock()])
    {
        let temporary = temp();
        let directory = regenerate(&temporary, relative, &stock);
        step(&directory).unwrap_or_else(|error| panic!("{relative}: {error}"));
        for (path, _) in &stock {
            assert_eq!(
                read(&directory.join(path)),
                read(&root().join(relative).join(path)),
                "{relative}/{path}"
            );
        }
        let prepared = snapshot(&directory);
        step(&directory).unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert!(
            prepared == snapshot(&directory),
            "{relative} changed after regeneration"
        );
    }
}

fn replace_in(path: &Path, old: &str, new: &str) {
    let source = read(path);
    assert!(source.contains(old), "{} lacks {old:?}", path.display());
    write(path, &source.replace(old, new));
}

#[test]
fn go_prepare_rejects_nil_array_resources() {
    let temporary = temp();
    let directory = regenerate(&temporary, "sdk/go", &go_stock());
    prepare_go(&directory).unwrap();
    for (name, file) in [
        ("Config", "config.go"),
        ("Hook", "hook.go"),
        ("VirtualKey", "virtualKey.go"),
    ] {
        let source = read(&directory.join("busbar").join(file));
        assert!(
            source.contains(&format!(
                "\t\tresource := resources[index]\n\t\tif resource == nil {{\n\t\t\treturn nil, fmt.Errorf(\"{name} array has nil resource at index %d\", index)\n\t\t}}\n\t\treturn resource, nil"
            )),
            "missing nil resource guard in {name}.Index"
        );
    }
}

#[test]
fn go_secret_accessor_change_fails() {
    let temporary = temp();
    let directory = copy(&temporary, "sdk/go");
    replace_in(
        &directory.join("busbar/config/config.go"),
        "config.GetSecret(ctx, \"busbar:clientKeyPem\")",
        "config.Require(ctx, \"busbar:clientKeyPem\")",
    );
    let error = prepare_go(&directory).unwrap_err();
    assert!(error.contains("clientKeyPem"), "{error}");
}

#[test]
fn go_prepare_validates_every_file_before_writing() {
    let temporary = temp();
    let directory = regenerate(&temporary, "sdk/go", &go_stock());
    replace_in(
        &directory.join("busbar/virtualKey.go"),
        "return vs[0].([]*VirtualKey)[vs[1].(int)]",
        "return nil",
    );
    let before = snapshot(&directory);
    let error = prepare_go(&directory).unwrap_err();
    assert!(error.contains("ApplyT"), "{error}");
    assert_eq!(snapshot(&directory), before);
}

#[test]
fn go_token_rewrite_stays_inside_get_token() {
    let temporary = temp();
    let directory = copy(&temporary, "sdk/go");
    let path = directory.join("busbar/config/config.go");
    let later =
        "\nfunc GetUser(ctx *pulumi.Context) string {\n\tvar value string\n\treturn value\n}\n";
    let stock = read(&path)
        .replace(
            "GetToken(ctx *pulumi.Context) pulumi.StringOutput",
            "GetToken(ctx *pulumi.Context) string",
        )
        .replace(
            "config.TrySecret(ctx, \"busbar:token\")",
            "config.Try(ctx, \"busbar:token\")",
        )
        .replace(
            "return pulumi.ToSecret(value).(pulumi.StringOutput)",
            "return value",
        );
    write(&path, &(stock + later));
    prepare_go(&directory).unwrap();
    let prepared = read(&path);
    assert!(prepared.contains("return pulumi.ToSecret(value).(pulumi.StringOutput)"));
    assert!(prepared.ends_with(later));
    prepare_go(&directory).unwrap();
    assert_eq!(read(&path), prepared);
}

#[test]
fn nodejs_secret_accessor_change_fails() {
    let temporary = temp();
    let directory = copy(&temporary, "sdk/nodejs");
    replace_in(
        &directory.join("config/vars.ts"),
        "__config.getSecret(\"clientKeyPem\")",
        "__config.require(\"clientKeyPem\")",
    );
    let error = prepare_nodejs(&directory).unwrap_err();
    assert!(error.contains("clientKeyPem"), "{error}");
}

#[test]
fn python_secret_accessor_change_fails() {
    let temporary = temp();
    let directory = copy(&temporary, "sdk/python");
    replace_in(
        &directory.join("pulumi_busbar/config/vars.py"),
        "__config__.get_secret('clientKeyPem')",
        "__config__.require('clientKeyPem')",
    );
    let error = prepare_python(&directory).unwrap_err();
    assert!(error.contains("clientKeyPem"), "{error}");
}

#[test]
fn python_missing_config_class_fails_clearly() {
    let temporary = temp();
    let directory = copy(&temporary, "sdk/python");
    replace_in(
        &directory.join("pulumi_busbar/config/vars.py"),
        "class _ExportableConfig",
        "class _RenamedConfig",
    );
    let error = prepare_python(&directory).unwrap_err();
    assert!(error.contains("_ExportableConfig"), "{error}");
}

#[test]
fn python_stub_names_follow_runtime_accessors() {
    // The generator names stub declarations after config keys; the runtime
    // property names win.
    let temporary = temp();
    let directory = copy(&temporary, "sdk/python");
    let stub = directory.join("pulumi_busbar/config/__init__.pyi");
    replace_in(
        &stub,
        "ca_cert_pem: Optional[str]",
        "caCertPem: Optional[str]",
    );
    replace_in(
        &stub,
        "client_cert_pem: Optional[str]",
        "clientCertPem: Optional[str]",
    );
    prepare_python(&directory).unwrap();
    assert_eq!(
        read(&stub),
        read(&root().join("sdk/python/pulumi_busbar/config/__init__.pyi"))
    );
}

#[test]
fn go_prepare_sets_package_defaults_on_resource_lookups() {
    let temporary = temp();
    let directory = regenerate(&temporary, "sdk/go", &go_stock());
    prepare_go(&directory).unwrap();
    for (name, file) in [
        ("Config", "config.go"),
        ("Hook", "hook.go"),
        ("VirtualKey", "virtualKey.go"),
    ] {
        let source = read(&directory.join("busbar").join(file));
        let (_, lookup) = source.split_once(&format!("func Get{name}(")).unwrap();
        let (before_read, _) = lookup.split_once("ctx.ReadResource(").unwrap();
        assert_eq!(
            before_read
                .matches("opts = internal.PkgResourceDefaultOpts(opts)")
                .count(),
            1,
            "Get{name} must apply package defaults before reading"
        );
    }
}
