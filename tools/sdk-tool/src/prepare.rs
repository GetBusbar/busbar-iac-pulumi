//! Post-process generated SDKs: preserve secret config accessors, caller-owned
//! constructor inputs, config type stubs and package layout. Every edit fails
//! loudly when the generated code no longer has the shape it rewrites.

use crate::json::{self, Value};
use std::fs;
use std::path::Path;

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Apply one post-processing edit, or fail if the generated code changed shape.
fn rewrite(source: &str, old: &str, new: &str, sdk: &str) -> Result<String, String> {
    if source.contains(old) {
        return Ok(source.replace(old, new));
    }
    if source.contains(new) {
        return Ok(source.to_string());
    }
    Err(format!("generated {sdk} SDK no longer contains {old:?}"))
}

/// Preserve secrets and caller-owned inputs in the generated Go SDK.
pub fn prepare_go(directory: &Path) -> Result<(), String> {
    let go = |source: &str, old: &str, new: &str| rewrite(source, old, new, "Go");
    let path = directory.join("busbar/config/config.go");
    let mut source = read(&path)?;
    source = go(
        &source,
        "func GetClientKeyPem(ctx *pulumi.Context) string {",
        "func GetClientKeyPem(ctx *pulumi.Context) pulumi.StringOutput {",
    )?;
    source = go(
        &source,
        "config.Get(ctx, \"busbar:clientKeyPem\")",
        "config.GetSecret(ctx, \"busbar:clientKeyPem\")",
    )?;
    source = go(
        &source,
        "func GetToken(ctx *pulumi.Context) string {",
        "func GetToken(ctx *pulumi.Context) pulumi.StringOutput {",
    )?;
    source = go(
        &source,
        "config.Try(ctx, \"busbar:token\")",
        "config.TrySecret(ctx, \"busbar:token\")",
    )?;
    // Only GetToken's own `return value` becomes a secret; check the already-rewritten form
    // first so running prepare_go twice stays idempotent instead of matching inside the replacement.
    let start = source
        .find("func GetToken(")
        .ok_or_else(|| "generated Go SDK no longer defines GetToken".to_string())?;
    let end = source[start..]
        .find("\n}\n")
        .map(|offset| start + offset)
        .ok_or_else(|| "generated Go SDK GetToken has no closing brace".to_string())?;
    let body = if source[start..end].contains("return pulumi.ToSecret(value).(pulumi.StringOutput)")
    {
        source[start..end].to_string()
    } else {
        go(
            &source[start..end],
            "return value",
            "return pulumi.ToSecret(value).(pulumi.StringOutput)",
        )?
    };
    source = format!("{}{}{}", &source[..start], body, &source[end..]);
    let mut edits = vec![(path, source)];
    for (name, filename) in [
        ("Provider", "provider.go"),
        ("Config", "config.go"),
        ("Hook", "hook.go"),
        ("VirtualKey", "virtualKey.go"),
    ] {
        let path = directory.join("busbar").join(filename);
        let mut source = read(&path)?;
        // RegisterResource reads args from a goroutine; copy them so callers may reuse theirs.
        // Both values and pointers implement Pulumi inputs. Leave deferred inputs intact.
        let collections: &[(&str, &str, &str)] = match name {
            "Hook" => &[("Phase", "StringArray", "slices")],
            "VirtualKey" => &[
                ("AllowedPools", "StringArray", "slices"),
                ("Labels", "StringMap", "maps"),
            ],
            _ => &[],
        };
        let mut clones = String::new();
        for (field, kind, package) in collections {
            clones.push_str(&format!(
                "\t\tswitch values := args.{field}.(type) {{\n\
                 \t\tcase pulumi.{kind}:\n\
                 \t\t\targsCopy.{field} = {package}.Clone(values)\n\
                 \t\tcase *pulumi.{kind}:\n\
                 \t\t\tif values == nil {{\n\
                 \t\t\t\targsCopy.{field} = nil\n\
                 \t\t\t}} else {{\n\
                 \t\t\t\targsCopy.{field} = {package}.Clone(*values)\n\
                 \t\t\t}}\n\
                 \t\t}}\n"
            ));
        }
        let anchor = format!(
            "name string, args *{name}Args, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\
             \tif args == nil {{"
        );
        let replacement = format!(
            "name string, args *{name}Args, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\
             \tif args != nil {{\n\t\targsCopy := *args\n{clones}\t\targs = &argsCopy\n\t}}\n\
             \tif args == nil {{"
        );
        source = go(&source, &anchor, &replacement)?;
        // Limit capacity so append never writes into caller-owned options.
        source = go(
            &source,
            "opts = append(opts, secrets)",
            "opts = append(opts[:len(opts):len(opts)], secrets)",
        )?;
        if name != "Provider" {
            let imports = match name {
                "Hook" => "\t\"context\"\n\t\"fmt\"\n\t\"reflect\"\n\t\"slices\"",
                "VirtualKey" => "\t\"context\"\n\t\"fmt\"\n\t\"maps\"\n\t\"reflect\"\n\t\"slices\"",
                _ => "\t\"context\"\n\t\"fmt\"\n\t\"reflect\"",
            };
            source = go(&source, "\t\"context\"\n\t\"reflect\"", imports)?;
            source = go(
                &source,
                &format!(
                    "pulumi.All(o, i).ApplyT(func(vs []interface{{}}) *{name} {{\n\t\treturn vs[0].([]*{name})[vs[1].(int)]"
                ),
                &format!(
                    "pulumi.All(o, i).ApplyT(func(vs []interface{{}}) (*{name}, error) {{\n\t\tresources, index := vs[0].([]*{name}), vs[1].(int)\n\t\tif index < 0 || index >= len(resources) {{\n\t\t\treturn nil, fmt.Errorf(\"{name} index %d out of bounds for length %d\", index, len(resources))\n\t\t}}\n\t\tresource := resources[index]\n\t\tif resource == nil {{\n\t\t\treturn nil, fmt.Errorf(\"{name} array has nil resource at index %d\", index)\n\t\t}}\n\t\treturn resource, nil"
                ),
            )?;
            source = go(
                &source,
                &format!(
                    "pulumi.All(o, k).ApplyT(func(vs []interface{{}}) *{name} {{\n\t\treturn vs[0].(map[string]*{name})[vs[1].(string)]"
                ),
                &format!(
                    "pulumi.All(o, k).ApplyT(func(vs []interface{{}}) (*{name}, error) {{\n\t\tresources, key := vs[0].(map[string]*{name}), vs[1].(string)\n\t\tresource, ok := resources[key]\n\t\tif !ok || resource == nil {{\n\t\t\treturn nil, fmt.Errorf(\"{name} map has no resource for key %q\", key)\n\t\t}}\n\t\treturn resource, nil"
                ),
            )?;
            let get_secrets: &[(&str, &str, &str)] = match name {
                "Config" => &[("Document", "document", "pulumi.StringPtrOutput")],
                "Hook" => &[("Settings", "settings", "pulumi.StringPtrOutput")],
                "VirtualKey" => &[
                    ("IssuedSecret", "issuedSecret", "pulumi.StringPtrOutput"),
                    ("Token", "token", "pulumi.StringPtrOutput"),
                ],
                _ => &[],
            };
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
            let get_anchor = format!(
                "func Get{name}(ctx *pulumi.Context,\n\tname string, id pulumi.IDInput, state *{name}State, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\tvar resource {name}\n\terr := ctx.ReadResource("
            );
            let get_replacement = format!(
                "func Get{name}(ctx *pulumi.Context,\n\tname string, id pulumi.IDInput, state *{name}State, opts ...pulumi.ResourceOption) (*{name}, error) {{\n\tif state != nil {{\n\t\tstateCopy := *state\n\t\tstate = &stateCopy\n{wrap_fields}\t}}\n\tsecrets := pulumi.AdditionalSecretOutputs([]string{{\n{secret_names}\t}})\n\topts = append(opts[:len(opts):len(opts)], secrets)\n\topts = internal.PkgResourceDefaultOpts(opts)\n\tvar resource {name}\n\terr := ctx.ReadResource("
            );
            source = go(&source, &get_anchor, &get_replacement)?;
            let ret_anchor = format!(
                "\terr := ctx.ReadResource(\"busbar:index/{}:{name}\", name, id, state, &resource, opts...)\n\tif err != nil {{\n\t\treturn nil, err\n\t}}\n\treturn &resource, nil\n",
                match name {
                    "Config" => "config",
                    "Hook" => "hook",
                    "VirtualKey" => "virtualKey",
                    _ => unreachable!(),
                }
            );
            let ret_replacement = format!(
                "\terr := ctx.ReadResource(\"busbar:index/{}:{name}\", name, id, state, &resource, opts...)\n\tif err != nil {{\n\t\treturn nil, err\n\t}}\n{wrap_outputs}\treturn &resource, nil\n",
                match name {
                    "Config" => "config",
                    "Hook" => "hook",
                    "VirtualKey" => "virtualKey",
                    _ => unreachable!(),
                }
            );
            source = go(&source, &ret_anchor, &ret_replacement)?;
            source = go(
                &source,
                &format!("{name}Array{{ {name}Args{{...}} }}"),
                &format!("{name}Array{{resource}} // resource is returned by New{name}."),
            )?;
            source = go(
                &source,
                &format!("{name}Map{{ \"key\": {name}Args{{...}} }}"),
                &format!("{name}Map{{\"key\": resource}} // resource is returned by New{name}."),
            )?;
        }
        edits.push((path, source));
    }
    for (path, source) in edits {
        write(&path, &source)?;
    }
    Ok(())
}

/// The generator's secret input wrapper, which drops empty strings.
fn truthy_secret(object: &str, key: &str) -> String {
    format!(
        "resourceInputs[\"{key}\"] = {object}?.{key} ? pulumi.secret({object}.{key}) : undefined;"
    )
}

/// A secret input wrapper that keeps every supplied value.
fn defined_secret(object: &str, key: &str) -> String {
    format!(
        "resourceInputs[\"{key}\"] = {object}?.{key} === undefined ? undefined : pulumi.secret({object}.{key});"
    )
}

const NODE_BUILD: &str = r#"node -e "require('fs').rmSync('bin', {recursive: true, force: true})" && tsc && node -e "require('fs').copyFileSync('package.json', 'bin/package.json')""#;

/// Prepare the generated Node.js package layout and secret config accessors.
pub fn prepare_nodejs(directory: &Path) -> Result<(), String> {
    let node = |source: &str, old: &str, new: &str| rewrite(source, old, new, "Node.js");
    let path = directory.join("package.json");
    let context = |error: String| format!("{}: {error}", path.display());
    let mut package = json::parse(&read(&path)?).map_err(context)?;
    package
        .set("main", Value::str("bin/index.js"))
        .map_err(context)?;
    package
        .set("types", Value::str("bin/index.d.ts"))
        .map_err(context)?;
    package
        .set(
            "files",
            Value::Array(vec![Value::str("bin"), Value::str("README.md")]),
        )
        .map_err(context)?;
    package
        .set(
            "overrides",
            Value::Object(vec![
                ("@opentelemetry/core".to_string(), Value::str("^2.12.2")),
                (
                    "@opentelemetry/resources".to_string(),
                    Value::str("^2.12.1"),
                ),
                ("google-protobuf".to_string(), Value::str("^4.0.3")),
                ("yargs".to_string(), Value::str("^18.1.0")),
            ]),
        )
        .map_err(context)?;
    if package.get("scripts").is_none() {
        package
            .set("scripts", Value::Object(Vec::new()))
            .map_err(context)?;
    }
    let scripts = package
        .get_mut("scripts")
        .ok_or_else(|| context("no scripts object".to_string()))?;
    // Clear old compiler output so modules removed from the SDK are not packed.
    scripts
        .set("build", Value::str(NODE_BUILD))
        .map_err(context)?;
    scripts
        .set("prepack", Value::str("npm run build"))
        .map_err(context)?;
    scripts
        .set(
            "test",
            Value::str("npm run build && node --test tests/virtualKey.test.js"),
        )
        .map_err(context)?;
    let package_out = json::to_string_indent(&package, 4) + "\n";

    let config_path = directory.join("config/vars.ts");
    let mut config = read(&config_path)?;
    for name in ["token", "clientKeyPem"] {
        config = node(
            &config,
            &format!("export declare const {name}: string | undefined;"),
            &format!("export declare const {name}: pulumi.Output<string> | undefined;"),
        )?;
    }
    config = node(
        &config,
        "__config.get(\"clientKeyPem\")",
        "__config.getSecret(\"clientKeyPem\")",
    )?;
    config = node(
        &config,
        "return __config.get(\"token\") ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");",
        "const value = __config.getSecret(\"token\");\n        if (value !== undefined) { return value; }\n        const env = utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");\n        return env === undefined ? undefined : pulumi.secret(env);",
    )?;

    // The explicit provider must keep its environment token secret, like the Go
    // and Python constructors do.
    let provider_path = directory.join("provider.ts");
    let mut provider = node(
        &read(&provider_path)?,
        "resourceInputs[\"token\"] = (args?.token ? pulumi.secret(args.token) : undefined) ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");",
        "const token = args?.token ?? utilities.getEnv(\"BUSBAR_ADMIN_TOKEN\");\n            resourceInputs[\"token\"] = token !== undefined ? pulumi.secret(token) : undefined;",
    )?;
    provider = node(
        &provider,
        &truthy_secret("args", "clientKeyPem"),
        &defined_secret("args", "clientKeyPem"),
    )?;

    let mut resource_files = Vec::new();
    for (filename, class, args, state) in [
        ("config_.ts", "Config", &["document"][..], &["document"][..]),
        ("hook.ts", "Hook", &["settings"][..], &["settings"][..]),
        (
            "virtualKey.ts",
            "VirtualKey",
            &[][..],
            &["issuedSecret", "token"][..],
        ),
    ] {
        let resource_path = directory.join(filename);
        let mut resource = read(&resource_path)?;
        // An empty id is falsy, so the runtime would register a new resource instead of reading.
        resource = node(
            &resource,
            &format!(
                "): {class} {{\n        return new {class}(name, <any>state, {{ ...opts, id: id }});"
            ),
            &format!(
                "): {class} {{\n        if (!id) {{\n            throw new Error(\"{class}.get requires a non-empty id\");\n        }}\n        return new {class}(name, <any>state, {{ ...opts, id: id }});"
            ),
        )?;
        for key in state {
            resource = node(
                &resource,
                &format!("resourceInputs[\"{key}\"] = state?.{key};"),
                &defined_secret("state", key),
            )?;
        }
        // Keep explicitly supplied empty strings, as the Go and Python SDKs do.
        for key in args {
            resource = node(
                &resource,
                &truthy_secret("args", key),
                &defined_secret("args", key),
            )?;
        }
        resource_files.push((resource_path, resource));
    }

    write(&path, &package_out)?;
    write(&config_path, &config)?;
    write(&provider_path, &provider)?;
    for (resource_path, resource) in resource_files {
        write(&resource_path, &resource)?;
    }
    Ok(())
}

/// The methods of the generated `_ExportableConfig` class, as (name, text).
/// Returns None when the class is missing.
fn exportable_config_methods(source: &str) -> Option<Vec<(String, String)>> {
    let lines: Vec<&str> = source.lines().collect();
    let start = lines.iter().position(|line| {
        line.strip_prefix("class _ExportableConfig")
            .is_some_and(|rest| rest.starts_with('(') || rest.starts_with(':'))
    })?;
    let mut methods: Vec<(String, String)> = Vec::new();
    let mut body_indent: Option<usize> = None;
    let mut current: Option<(String, String)> = None;
    for line in &lines[start + 1..] {
        if line.trim().is_empty() {
            if let Some((_, text)) = current.as_mut() {
                text.push('\n');
            }
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            break;
        }
        let body = *body_indent.get_or_insert(indent);
        if indent <= body {
            if let Some(method) = current.take() {
                methods.push(method);
            }
            if indent == body {
                if let Some(rest) = line.trim_start().strip_prefix("def ") {
                    let name = rest.split('(').next().unwrap_or("").trim().to_string();
                    current = Some((name, String::new()));
                }
            }
        }
        if let Some((_, text)) = current.as_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    if let Some(method) = current.take() {
        methods.push(method);
    }
    Some(methods)
}

/// The string-literal first arguments of `__config__.<accessor>(...)` calls.
fn config_keys(text: &str) -> Vec<String> {
    const CALLEE: &str = "__config__.";
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(CALLEE) {
        let preceded_by_name = rest[..index].chars().next_back().is_some_and(|character| {
            character.is_alphanumeric() || character == '_' || character == '.'
        });
        let after = &rest[index + CALLEE.len()..];
        rest = after;
        if preceded_by_name {
            continue;
        }
        let accessor = after
            .find(|character: char| !(character.is_alphanumeric() || character == '_'))
            .unwrap_or(after.len());
        if accessor == 0 {
            continue;
        }
        let Some(arguments) = after[accessor..].trim_start().strip_prefix('(') else {
            continue;
        };
        let arguments = arguments.trim_start();
        let quote = match arguments.chars().next() {
            Some(quote @ ('\'' | '"')) => quote,
            _ => continue,
        };
        let literal = &arguments[1..];
        if let Some(end) = literal.find(quote) {
            keys.push(literal[..end].to_string());
        }
    }
    keys
}

/// Rename stub declarations `<key>:` to `<name>:` at the start of a line.
fn rename_declaration(stub: &str, key: &str, name: &str) -> String {
    let old = format!("{key}:");
    let mut out = String::with_capacity(stub.len());
    for line in stub.split_inclusive('\n') {
        match line.strip_prefix(old.as_str()) {
            Some(rest) => {
                out.push_str(name);
                out.push(':');
                out.push_str(rest);
            }
            None => out.push_str(line),
        }
    }
    out
}

/// Align generated Python config stubs with the runtime and keep secret outputs.
pub fn prepare_python(directory: &Path) -> Result<(), String> {
    let python = |source: &str, old: &str, new: &str| rewrite(source, old, new, "Python");
    let config = directory.join("pulumi_busbar/config");
    let runtime_path = config.join("vars.py");
    let mut source = read(&runtime_path)?;
    let stub_path = config.join("__init__.pyi");
    let mut stub = read(&stub_path)?;
    let methods = exportable_config_methods(&source)
        .ok_or_else(|| "generated Python SDK no longer defines _ExportableConfig".to_string())?;
    for (name, text) in &methods {
        for key in config_keys(text) {
            stub = rename_declaration(&stub, &key, name);
        }
    }
    for name in ["token", "client_key_pem"] {
        stub = python(
            &stub,
            &format!("{name}: Optional[str]"),
            &format!("{name}: Optional[pulumi.Output[str]]"),
        )?;
    }
    for name in ["token", "client_key_pem"] {
        source = python(
            &source,
            &format!("def {name}(self) -> Optional[str]:"),
            &format!("def {name}(self) -> Optional[pulumi.Output[str]]:"),
        )?;
    }
    source = python(
        &source,
        "__config__.get('clientKeyPem')",
        "__config__.get_secret('clientKeyPem')",
    )?;
    source = python(
        &source,
        "return __config__.get('endpoint') or _utilities.get_env('BUSBAR_ENDPOINT')",
        "value = __config__.get('endpoint')\n        return _utilities.get_env('BUSBAR_ENDPOINT') if value is None else value",
    )?;
    source = python(
        &source,
        "return __config__.get('token') or _utilities.get_env('BUSBAR_ADMIN_TOKEN')",
        "value = __config__.get_secret('token')\n        if value is not None:\n            return value\n        value = _utilities.get_env('BUSBAR_ADMIN_TOKEN')\n        return pulumi.Output.secret(value) if value is not None else None",
    )?;
    let mut resource_files = Vec::new();
    for (filename, keys) in [
        ("config_.py", &["document"][..]),
        ("hook.py", &["settings"][..]),
        ("virtual_key.py", &["issued_secret", "token"][..]),
    ] {
        let resource_path = directory.join("pulumi_busbar").join(filename);
        let mut resource = read(&resource_path)?;
        for key in keys {
            resource = python(
                &resource,
                &format!("\n        __props__.__dict__[\"{key}\"] = {key}\n"),
                &format!(
                    "\n        __props__.__dict__[\"{key}\"] = None if {key} is None else pulumi.Output.secret({key})\n"
                ),
            )?;
        }
        resource_files.push((resource_path, resource));
    }
    let readme = read(&directory.join("pulumi_busbar/README.md"))?;
    write(&stub_path, &stub)?;
    write(&runtime_path, &source)?;
    for (resource_path, resource) in resource_files {
        write(&resource_path, &resource)?;
    }
    write(&directory.join("README.md"), &readme)
}
