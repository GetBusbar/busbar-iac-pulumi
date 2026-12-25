//! Checks on the committed CI configuration, Makefile, schema and generated SDKs.

mod common;

use common::*;
use sdk_tool::json::Value;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

// ---------------------------------------------------------------------------
// CI must run on the native (Mac host) class and bound the Go test run (a stuck
// run once burned the 1h job timeout).
// ---------------------------------------------------------------------------

fn ci() -> String {
    read(&root().join(".gitlab-ci.yml"))
}

const COMMANDS: [&str; 7] = [
    "provider:build ./...",
    "provider:vet ./...",
    "provider:test -timeout 20m ./...",
    "sdk:build ./...",
    "sdk:vet ./...",
    "sdk:test -timeout 20m ./...",
    "repo:test --locked --manifest-path tools/sdk-tool/Cargo.toml",
];

#[test]
fn ci_default_tag_is_native() {
    let ci = ci();
    let mut lines = ci.lines().skip_while(|line| *line != "default:").skip(1);
    let tags = lines
        .by_ref()
        .take_while(|line| line.starts_with("  "))
        .find_map(|line| line.strip_prefix("  tags: ["))
        .expect("default tags");
    assert_eq!(tags.split(']').next(), Some("\"native\""));
}

#[test]
fn ci_go_toolchain_matches_darwin_arm64() {
    let ci = read(&root().join("ci/go-setup.sh"));
    assert!(ci.contains("darwin-arm64.tar.gz"));
    assert!(!ci.contains("linux-amd64"));
    assert!(ci.contains("8b4ad658d0e26c675a8ea1577dd19720e0abaa71d1b74745fb780e271889674d"));
}

#[test]
fn ci_has_one_ordinary_job() {
    let ci = ci();
    let keys: Vec<&str> = ci
        .lines()
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with([' ', '\t', '#'])
                && !line.starts_with("---")
                && !line.starts_with("...")
        })
        .filter_map(|line| {
            let trimmed = line.split('#').next().unwrap_or(line).trim_end();
            let (key, _) = trimmed.split_once(':')?;
            let key = key.trim();
            (!key.is_empty()).then_some(key)
        })
        .collect();
    assert_eq!(
        keys,
        ["workflow", "stages", "default", "variables", "ci", "mirror"]
    );
    assert!(ci.contains("    - sh ci/run.sh"));
}

#[test]
fn ci_runs_every_check_and_fails_fast() {
    let run = root().join("ci/run.sh");
    assert!(run.is_file(), "sequential CI entry point missing");
    let temporary = temp();
    let fixture = temporary.path();
    for directory in ["provider", "sdk", "bin", "ci"] {
        std::fs::create_dir(fixture.join(directory)).unwrap();
    }
    std::fs::create_dir(fixture.join("provider/shim")).unwrap();
    std::fs::create_dir(fixture.join("sdk/nodejs")).unwrap();
    write(
        &fixture.join("sdk/nodejs/package.json"),
        r#"{"version":"0.0.1"}"#,
    );
    write(
        &fixture.join("sdk/nodejs/package-lock.json"),
        r#"{"name":"@getbusbar/pulumi-busbar","lockfileVersion":3}"#,
    );
    let stub = r#"#!/bin/sh
name=${PWD##*/}
case "$name" in sdk|provider|shim|nodejs) ;; *) name=repo ;; esac
printf '%s:%s\n' "$name" "$*" >> "$LOG"
count=$(wc -l < "$LOG" | tr -d ' ')
[ "$count" != "$FAIL_AT" ] || exit 19
"#;
    for executable in ["go", "cargo", "node", "npm", "make"] {
        let path = fixture.join("bin").join(executable);
        write(&path, stub);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        fixture.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut commands = COMMANDS.to_vec();
    commands.splice(
        commands.len() - 1..commands.len() - 1,
        [
            "nodejs:ci --include=dev --ignore-scripts --no-audit --no-fund",
            "nodejs:test",
        ],
    );
    commands.splice(
        3..3,
        [
            "shim:build ./...",
            "shim:vet ./...",
            "shim:test -timeout 20m ./...",
        ],
    );
    commands.push("repo:drift");
    for failure in 0..=commands.len() {
        let log = fixture.join("commands");
        write(&log, "");
        let result = Command::new("sh")
            .arg(&run)
            .current_dir(fixture)
            .env("PATH", &path)
            .env("LOG", &log)
            .env("FAIL_AT", failure.to_string())
            .output()
            .unwrap();
        let expected: &[&str] = if failure == 0 {
            &commands
        } else {
            &commands[..failure]
        };
        assert_eq!(
            result.status.code(),
            Some(if failure == 0 { 0 } else { 19 }),
            "failure at {failure}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            read(&log).lines().collect::<Vec<_>>(),
            expected,
            "failure at {failure}"
        );
        assert_eq!(
            read(&fixture.join("sdk/nodejs/package.json")),
            r#"{"version":"0.0.1"}"#
        );
        assert_eq!(
            read(&fixture.join("sdk/nodejs/package-lock.json")),
            r#"{"name":"@getbusbar/pulumi-busbar","lockfileVersion":3}"#,
            "committed package-lock.json must stay intact"
        );
    }
}

// ---------------------------------------------------------------------------
// Exercise only the drift recipe; provider generation needs the pinned Pulumi CLI.
// ---------------------------------------------------------------------------

#[test]
fn untracked_generated_source_fails_drift() {
    let makefile = read(&root().join("Makefile"));
    let block = makefile
        .split_once("drift::")
        .expect("drift target")
        .1
        .split("\n\n")
        .next()
        .unwrap();
    let commands: Vec<String> = block
        .lines()
        .skip(1)
        .filter(|line| line.starts_with('\t'))
        .map(|line| line.trim_start_matches(['\t', '@']).replace("$$", "$"))
        .collect();
    let script = commands.join("\n");
    let identity = [
        ("GIT_AUTHOR_NAME", "Fixture"),
        ("GIT_AUTHOR_EMAIL", "fixture@example.test"),
        ("GIT_COMMITTER_NAME", "Fixture"),
        ("GIT_COMMITTER_EMAIL", "fixture@example.test"),
    ];
    let temporary = temp();
    let directory = temporary.path();
    let drift = || {
        let mut command = Command::new("sh");
        command
            .args(["-ec", script.as_str()])
            .current_dir(directory)
            .envs(identity);
        isolate_git(&mut command);
        command.output().unwrap().status.success()
    };
    git(directory, &["init", "-q"]);
    assert!(drift());
    write(
        &directory.join("newResource.ts"),
        "export const resource = 1;\n",
    );
    assert!(!drift(), "new generated source must fail drift");
    git(directory, &["add", "newResource.ts"]);
    let mut commit_cmd = Command::new("git");
    commit_cmd
        .args(["commit", "-qm", "generated"])
        .current_dir(directory)
        .envs(identity);
    isolate_git(&mut commit_cmd);
    let commit = commit_cmd.status().unwrap();
    assert!(commit.success());
    assert!(drift());
    write(
        &directory.join("newResource.ts"),
        "export const resource = 2;\n",
    );
    assert!(!drift(), "changed generated source must fail drift");
}

// ---------------------------------------------------------------------------
// Documentation emitted from the bridge's upstream sources.
// ---------------------------------------------------------------------------

#[test]
fn examples_and_literal_identifiers_survive_generation() {
    let root = root();
    let mut files = vec![root.join("provider/cmd/pulumi-resource-busbar/schema-embed.json")];
    for extension in ["go", "ts", "py"] {
        // Generated sources only: skip installed packages and compiler output.
        files.extend(
            files_with_extension(&root.join("sdk"), extension)
                .into_iter()
                .filter(|path| {
                    !path
                        .strip_prefix(&root)
                        .unwrap()
                        .components()
                        .any(|part| part.as_os_str() == "node_modules" || part.as_os_str() == "bin")
                }),
        );
    }
    for path in &files {
        let text = read(path);
        for invalid in [
            "busbarAdminToken",
            "busbar_admin_token",
            "%!v(PANIC=",
            "BUSBAR*CONFIG*OVERLAY",
            "issue*aws*credential",
            "GetInfo(ctx, map[string]interface{}",
        ] {
            assert!(!text.contains(invalid), "{invalid} in {}", path.display());
        }
        // Markdown pairs underscores in snake_case names into emphasis, which
        // the bridge writes back as `*` (expires_at became expires*at).
        let emphasized = text.as_bytes().windows(3).position(|window| {
            window[0].is_ascii_lowercase() && window[1] == b'*' && window[2].is_ascii_lowercase()
        });
        assert!(
            emphasized.is_none(),
            "snake_case identifier rendered as emphasis in {}: {:?}",
            path.display(),
            emphasized.map(|index| String::from_utf8_lossy(
                &text.as_bytes()[index.saturating_sub(20)..(index + 20).min(text.len())]
            ))
        );
    }
    let schema = schema();
    let description = at(
        &schema,
        &["functions", "busbar:index/getInfo:getInfo", "description"],
    )
    .as_str()
    .unwrap();
    assert!(description.contains("busbar.GetInfo(ctx)"));
    assert!(description.contains("pulumi.String(current.Version)"));
    assert!(description.contains("pulumi.ToStringArray(current.AuthModules)"));
    // The bridge demotes a markdown H1 into a malformed "## #" heading.
    assert!(
        description.starts_with("Read the gateway version"),
        "{description}"
    );
    assert!(
        !read(&root.join("provider/cmd/pulumi-resource-busbar/schema-embed.json")).contains("## #")
    );
    for relative in [
        "sdk/nodejs/getInfo.ts",
        "sdk/go/busbar/getInfo.go",
        "sdk/python/pulumi_busbar/get_info.py",
    ] {
        assert!(!read(&root.join(relative)).contains("## #"), "{relative}");
    }

    for relative in ["sdk/nodejs/hook.ts", "sdk/go/busbar/hook.go"] {
        let hook_doc = read(&root.join(relative));
        assert!(hook_doc.contains("get_hooks"), "{relative}");
        assert!(hook_doc.contains("post_hooks"), "{relative}");
        assert!(!hook_doc.contains("getHooks"), "{relative}");
        assert!(!hook_doc.contains("postHooks"), "{relative}");
    }
}

// ---------------------------------------------------------------------------
// Node.js package.
// ---------------------------------------------------------------------------

fn package() -> Value {
    read_json(&root().join("sdk/nodejs/package.json"))
}

#[test]
fn node_package_version_is_valid_semver() {
    let package = package();
    let version = at(&package, &["version"]).as_str().unwrap();
    assert!(
        version_triple(version).is_some(),
        "sdk/nodejs/package.json version must be valid semver, got {version:?}"
    );
}

fn version_triple(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            part.parse::<u64>().ok()
        } else {
            None
        }
    });
    let triple = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(triple)
}

#[test]
fn node_pulumi_dependency_meets_generator_runtime_floor() {
    // pkg/v3 v3.251.0 nodejs.MinimumValidSDKVersion is ^3.142.0.
    let package = package();
    let requirement = at(&package, &["dependencies", "@pulumi/pulumi"])
        .as_str()
        .unwrap();
    let version = requirement
        .strip_prefix('^')
        .and_then(version_triple)
        .expect("expected a caret Pulumi SDK dependency");
    assert!(
        version >= (3, 142, 0),
        "regenerate Node SDK with the generator's minimum Pulumi version"
    );
}

#[test]
fn node_package_points_at_compiler_output_and_copies_version_metadata() {
    let package = package();
    assert_eq!(
        package.get("main").and_then(Value::as_str),
        Some("bin/index.js")
    );
    assert_eq!(
        package.get("types").and_then(Value::as_str),
        Some("bin/index.d.ts")
    );
    assert!(
        at(&package, &["scripts", "build"])
            .as_str()
            .unwrap()
            .contains("bin/package.json")
    );
    assert_eq!(
        at(&package, &["scripts", "prepack"]).as_str(),
        Some("npm run build")
    );
}

#[test]
fn node_build_removes_stale_compiler_output_before_compiling() {
    if !have("node") {
        eprintln!("skipped: node is required to run the build steps");
        return;
    }
    let package = package();
    let build = at(&package, &["scripts", "build"]).as_str().unwrap();
    let steps: Vec<&str> = build.split(" && ").collect();
    let compile = steps
        .iter()
        .position(|step| *step == "tsc")
        .expect("tsc step");
    let temporary = temp();
    let stale = temporary.path().join("bin/removedResource.js");
    write(&stale, "module.exports = {};\n");
    for step in &steps[..compile] {
        let status = Command::new("sh")
            .args(["-c", step])
            .current_dir(temporary.path())
            .status()
            .unwrap();
        assert!(status.success(), "{step}");
    }
    assert!(
        !stale.exists(),
        "packed SDK would ship modules removed from the schema"
    );
}

// ---------------------------------------------------------------------------
// Schema and manifests.
// ---------------------------------------------------------------------------

#[test]
fn creation_only_credentials_can_be_absent() {
    let schema = schema();
    let required = at(
        &schema,
        &[
            "resources",
            "busbar:index/virtualKey:VirtualKey",
            "required",
        ],
    )
    .as_array()
    .unwrap();
    for name in ["expiresAt", "issuedPublicId", "issuedSecret", "token"] {
        assert!(!required.contains(&Value::str(name)), "{name} is required");
    }
}

#[test]
fn virtual_key_credentials_are_secret_in_schema() {
    let schema = schema();
    let vk = at(
        &schema,
        &["resources", "busbar:index/virtualKey:VirtualKey"],
    );
    for properties in [
        at(vk, &["properties"]),
        at(vk, &["stateInputs", "properties"]),
    ] {
        for name in ["issuedSecret", "token"] {
            assert_eq!(
                at(properties, &[name])
                    .get("secret")
                    .and_then(Value::as_bool),
                Some(true),
                "VirtualKey.{name} must be secret"
            );
        }
    }
}

#[test]
fn generated_packages_use_the_getbusbar_plugin_server() {
    let root = root();
    let server = "github://api.github.com/getbusbar";
    assert_eq!(
        schema().get("pluginDownloadURL").and_then(Value::as_str),
        Some(server)
    );
    for manifest in [
        "sdk/go/busbar/pulumi-plugin.json",
        "sdk/python/pulumi_busbar/pulumi-plugin.json",
    ] {
        assert_eq!(
            read_json(&root.join(manifest))
                .get("server")
                .and_then(Value::as_str),
            Some(server),
            "{manifest}"
        );
    }
    assert_eq!(at(&package(), &["pulumi", "server"]).as_str(), Some(server));
}

#[test]
fn python_pulumi_dependency_meets_generator_runtime_floor() {
    // pkg/v3 v3.251.0 python.MinimumValidSDKVersion is >=3.231.0,<4.0.0.
    let setup = read(&root().join("sdk/python/setup.py"));
    let version = setup
        .lines()
        .map(|line| line.trim_matches([' ', '\t']))
        .find_map(|line| line.strip_prefix("'pulumi>=")?.strip_suffix(",<4.0.0',"))
        .and_then(version_triple)
        .expect("expected a Pulumi SDK requirement in setup.py");
    assert!(
        version >= (3, 231, 0),
        "regenerate Python SDK with the generator's minimum Pulumi version"
    );
}

#[test]
fn python_generator_uses_release_version() {
    let schema = schema();
    let python = at(&schema, &["language", "python"]);
    assert_eq!(
        python.get("respectSchemaVersion").and_then(Value::as_bool),
        Some(true)
    );
}

#[test]
fn nodejs_generator_uses_release_version() {
    let schema = schema();
    let nodejs = at(&schema, &["language", "nodejs"]);
    assert_eq!(
        nodejs.get("respectSchemaVersion").and_then(Value::as_bool),
        Some(true)
    );
}

#[test]
fn config_yaml_example_escapes_env_placeholder() {
    let schema = schema();
    let description = at(
        &schema,
        &["resources", "busbar:index/config:Config", "description"],
    )
    .as_str()
    .unwrap();
    let (_, yaml_and_after) = description
        .split_once("```yaml\n")
        .expect("Config yaml example");
    let (yaml_block, _) = yaml_and_after
        .split_once("\n```")
        .expect("Config yaml example closing fence");
    assert!(
        yaml_block.contains("sha256: $${BUSBAR_ADMIN_TOKEN_SHA256}"),
        "{yaml_block}"
    );
    assert!(
        !yaml_block.replace("$${BUSBAR_", "").contains("${BUSBAR_"),
        "{yaml_block}"
    );
}

#[test]
fn config_document_is_secret_for_create_read_and_lookup() {
    let schema = schema();
    let config = at(&schema, &["resources", "busbar:index/config:Config"]);
    for properties in [
        at(config, &["inputProperties"]),
        at(config, &["properties"]),
        at(config, &["stateInputs", "properties"]),
    ] {
        assert_eq!(
            at(properties, &["document"])
                .get("secret")
                .and_then(Value::as_bool),
            Some(true),
            "Config documents contain plaintext provider credentials"
        );
    }
}

// ---------------------------------------------------------------------------
// Generated config accessors.
// ---------------------------------------------------------------------------

fn python_config() -> (String, String) {
    let config = root().join("sdk/python/pulumi_busbar/config");
    (
        read(&config.join("__init__.pyi")),
        read(&config.join("vars.py")),
    )
}

/// Methods of the first class in `source`, as (name, text).
fn class_methods(source: &str) -> Vec<(String, String)> {
    let mut methods: Vec<(String, String)> = Vec::new();
    let mut in_class = false;
    for line in source.lines() {
        if !in_class {
            in_class = line.starts_with("class ");
            continue;
        }
        if !line.is_empty() && !line.starts_with(' ') {
            break;
        }
        if let Some(rest) = line.strip_prefix("    def ") {
            let name = rest.split('(').next().unwrap().to_string();
            methods.push((name, String::new()));
        }
        if let Some((_, text)) = methods.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    methods
}

#[test]
fn python_stub_names_match_runtime_properties() {
    let (stub, runtime) = python_config();
    // Top-level annotated names, outside docstrings.
    let mut in_docstring = false;
    let declared: std::collections::BTreeSet<&str> = stub
        .lines()
        .filter(|line| {
            let outside = !in_docstring;
            if line.matches("\"\"\"").count() % 2 == 1 {
                in_docstring = !in_docstring;
            }
            outside && !in_docstring
        })
        .filter_map(|line| {
            let (name, annotation) = line.split_once(": ")?;
            let identifier = !name.is_empty()
                && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
                && name
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '_');
            (identifier && !annotation.trim().is_empty()).then_some(name)
        })
        .collect();
    let methods = class_methods(&runtime);
    let actual: std::collections::BTreeSet<&str> =
        methods.iter().map(|(name, _)| name.as_str()).collect();
    assert!(!actual.is_empty());
    assert_eq!(declared, actual);
}

#[test]
fn python_credentials_and_environment_remain_secret() {
    let (_, runtime) = python_config();
    let methods = class_methods(&runtime);
    let body = |name: &str| {
        methods
            .iter()
            .find(|(method, _)| method == name)
            .map(|(_, text)| text.clone())
            .unwrap_or_else(|| panic!("no {name} accessor"))
    };
    let client_key_pem = body("client_key_pem");
    assert!(client_key_pem.contains("def client_key_pem(self) -> Optional[pulumi.Output[str]]:"));
    assert!(client_key_pem.contains("return __config__.get_secret('clientKeyPem')"));
    assert!(!client_key_pem.contains("__config__.get("));
    let token = body("token");
    assert!(token.contains("def token(self) -> Optional[pulumi.Output[str]]:"));
    // A configured token is returned as the secret output; the environment
    // fallback is wrapped as a secret; no token at all is None.
    assert!(token.contains(
        "        value = __config__.get_secret('token')\n\
         \x20       if value is not None:\n\
         \x20           return value\n\
         \x20       value = _utilities.get_env('BUSBAR_ADMIN_TOKEN')\n\
         \x20       return pulumi.Output.secret(value) if value is not None else None\n"
    ));
    assert!(!token.contains("__config__.get("));
}

#[test]
fn python_provider_registers_credentials_as_secrets() {
    let provider = read(&root().join("sdk/python/pulumi_busbar/provider.py"));
    // The environment fallback must be applied before the secret wrap so an
    // ambient BUSBAR_ADMIN_TOKEN is never stored in plaintext.
    assert!(provider.contains(
        "            if token is None:\n\
         \x20               token = _utilities.get_env('BUSBAR_ADMIN_TOKEN')\n\
         \x20           __props__.__dict__[\"token\"] = None if token is None else pulumi.Output.secret(token)\n"
    ));
    assert!(provider.contains(
        "            __props__.__dict__[\"client_key_pem\"] = None if client_key_pem is None else pulumi.Output.secret(client_key_pem)\n"
    ));
    assert!(provider.contains("additional_secret_outputs=[\"clientKeyPem\", \"token\"]"));
}

#[test]
fn node_and_go_accessors_use_secret_apis() {
    let root = root();
    let node = read(&root.join("sdk/nodejs/config/vars.ts"));
    let go = read(&root.join("sdk/go/busbar/config/config.go"));
    assert!(node.contains("__config.getSecret(\"token\")"));
    assert!(node.contains("__config.getSecret(\"clientKeyPem\")"));
    assert!(node.contains("pulumi.secret(env)"));
    assert!(go.contains("config.TrySecret(ctx, \"busbar:token\")"));
    assert!(go.contains("config.GetSecret(ctx, \"busbar:clientKeyPem\")"));
    assert!(go.contains("pulumi.ToSecret(value)"));
}

#[test]
fn node_provider_token_registration() {
    let directory = root().join("sdk/nodejs");
    if std::env::var_os("CI").is_none()
        && (!directory.join("bin/provider.js").is_file()
            || !directory.join("node_modules/@pulumi/pulumi").is_dir())
    {
        eprintln!("skipped: run the Node SDK build to exercise compiled provider registration");
        return;
    }
    let output = Command::new("node")
        .args([
            "--test",
            "--test-reporter=tap",
            "--test-name-pattern",
            "provider registers",
            "tests/virtualKey.test.js",
        ])
        .current_dir(directory)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("ok 1 - provider registers each defined token as secret")
            && stdout.contains("# pass 1"),
        "expected compiled provider token test to execute and pass:\n{stdout}\n{stderr}"
    );
}

#[test]
fn hook_on_empty_is_optional_in_schema_and_sdks() {
    let schema = schema();
    let hook = at(&schema, &["resources", "busbar:index/hook:Hook"]);
    assert_eq!(
        at(hook, &["properties", "onEmpty", "type"]).as_str(),
        Some("string")
    );
    assert!(
        at(hook, &["required"])
            .as_array()
            .unwrap()
            .iter()
            .all(|name| name.as_str() != Some("onEmpty"))
    );

    let root = root();
    assert!(
        read(&root.join("sdk/nodejs/hook.ts"))
            .contains("declare public readonly onEmpty: pulumi.Output<string | undefined>;")
    );
    let go = read(&root.join("sdk/go/busbar/hook.go"));
    assert!(go.contains("OnEmpty pulumi.StringPtrOutput `pulumi:\"onEmpty\"`"));
    assert!(go.contains("func (o HookOutput) OnEmpty() pulumi.StringPtrOutput"));
    assert!(
        read(&root.join("sdk/python/pulumi_busbar/hook.py"))
            .contains("def on_empty(self) -> pulumi.Output[Optional[_builtins.str]]:")
    );
}

#[test]
fn hook_phase_keeps_its_singular_name_in_schema() {
    let schema = schema();
    let hook = at(&schema, &["resources", "busbar:index/hook:Hook"]);
    for section in ["properties", "inputProperties"] {
        assert_eq!(
            at(hook, &[section, "phase", "type"]).as_str(),
            Some("array")
        );
        assert!(at(hook, &[section]).get("phases").is_none());
    }
}

#[test]
fn redacted_resource_outputs_are_optional_secrets_in_schema_and_sdks() {
    let schema = schema();
    let root = root();
    for (resource, file, node_file, field, go_field) in [
        ("Hook", "hook", "hook", "settings", "Settings"),
        ("Config", "config", "config_", "document", "Document"),
    ] {
        let token = format!("busbar:index/{file}:{resource}");
        let spec = at(&schema, &["resources", &token]);
        assert!(
            !at(spec, &["required"])
                .as_array()
                .unwrap()
                .contains(&Value::str(field))
        );
        for section in ["properties", "inputProperties"] {
            assert_eq!(at(spec, &[section, field, "secret"]).as_bool(), Some(true));
        }

        let node = read(&root.join(format!("sdk/nodejs/{node_file}.ts")));
        assert!(node.contains(&format!(
            "declare public readonly {field}: pulumi.Output<string | undefined>;"
        )));
        let go = read(&root.join(format!("sdk/go/busbar/{file}.go")));
        assert!(go.contains(&format!(
            "{go_field} pulumi.StringPtrOutput `pulumi:\"{field}\"`"
        )));
        assert!(go.contains(&format!(
            "func (o {resource}Output) {go_field}() pulumi.StringPtrOutput"
        )));
        let python = read(&root.join(format!("sdk/python/pulumi_busbar/{node_file}.py")));
        assert!(python.contains(&format!(
            "def {field}(self) -> pulumi.Output[Optional[_builtins.str]]:"
        )));

        let required_input = at(spec, &["requiredInputs"])
            .as_array()
            .unwrap()
            .contains(&Value::str(field));
        assert_eq!(required_input, resource == "Config");
        if resource == "Config" {
            assert!(node.contains("document: pulumi.Input<string>;"));
            assert!(go.contains("Document pulumi.StringInput\n"));
            assert!(python.contains("document: pulumi.Input[_builtins.str]):"));
            assert!(python.contains("raise TypeError(\"Missing required property 'document'\")"));
        }
    }
}
