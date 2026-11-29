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
    assert_eq!(tags.split(']').next(), Some("native"));
}

#[test]
fn ci_go_toolchain_matches_darwin_arm64() {
    // The native jobs (ci, drift) take Go from .go-setup: darwin-arm64, pinned by sha256.
    let ci = ci();
    let setup: String = ci
        .lines()
        .skip_while(|line| *line != ".go-setup:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(setup.contains("darwin-arm64.tar.gz"));
    assert!(!setup.contains("linux"));
    assert!(setup.contains("e3a42e67a7a8acf450ebada2b074c7ca863000ca514907b7185b45e8f5cdff57"));
}

/// The lines of the top-level job `name` (its header line excluded).
fn job(ci: &str, name: &str) -> String {
    ci.lines()
        .skip_while(|line| !line.starts_with(&format!("{name}:")))
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with("  "))
        .collect::<Vec<_>>()
        .join("\n")
}

// The live job boots the engine's latest-green product through busbar-ci's .live-host (the x86 pool,
// busbar-product-x86_64, the webrequest fixture), under the 15-minute job cap, with a linux-amd64 Go pinned by sha256.
#[test]
fn ci_integration_runs_on_the_live_host() {
    let ci = ci();
    assert!(ci.contains("templates/live-host.yml"));
    let integration = job(&ci, "integration");
    assert!(
        integration.contains("  extends: .live-host"),
        "{integration}"
    );
    assert!(integration.contains("  timeout: 15m"), "{integration}");
    assert!(
        integration.contains("go1.26.11.linux-amd64.tar.gz"),
        "{integration}"
    );
    assert!(
        integration.contains("9849f4e04ee35303714e34fbc3ac8ab44ea3e448a95aa182f91e3b9b79c710ec"),
        "{integration}"
    );
    assert!(
        integration.contains("pulumi-v3.251.0-linux-x64.tar.gz"),
        "{integration}"
    );
    assert!(!integration.contains("aarch64"), "{integration}");
    assert!(!integration.contains("before_script"), "{integration}");
}

#[test]
fn ci_has_one_ordinary_job() {
    let ci = ci();
    let jobs: Vec<&str> = ci
        .lines()
        .filter_map(|line| line.strip_suffix(':'))
        .filter(|name| {
            name.starts_with(|first: char| first.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character == '-')
        })
        .collect();
    assert_eq!(
        jobs,
        ["workflow", "include", "default", "variables", "ci", "drift"]
    );
    assert!(ci.contains("    - sh ci/run.sh"));
}

#[test]
fn ci_runs_every_check_and_fails_fast() {
    let run = root().join("ci/run.sh");
    assert!(run.is_file(), "sequential CI entry point missing");
    let temporary = temp();
    let fixture = temporary.path();
    for directory in ["provider", "sdk", "bin"] {
        std::fs::create_dir(fixture.join(directory)).unwrap();
    }
    let stub = r#"#!/bin/sh
name=${PWD##*/}
[ "$name" = sdk ] || [ "$name" = provider ] || name=repo
printf '%s:%s\n' "$name" "$*" >> "$LOG"
count=$(wc -l < "$LOG" | tr -d ' ')
[ "$count" != "$FAIL_AT" ] || exit 19
"#;
    for executable in ["go", "cargo"] {
        let path = fixture.join("bin").join(executable);
        write(&path, stub);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        fixture.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for failure in 0..=COMMANDS.len() {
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
            &COMMANDS
        } else {
            &COMMANDS[..failure]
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
        Command::new("sh")
            .args(["-ec", script.as_str()])
            .current_dir(directory)
            .envs(git_env())
            .envs(identity)
            .output()
            .unwrap()
            .status
            .success()
    };
    git(directory, &["init", "-q"]);
    assert!(drift());
    write(
        &directory.join("newResource.ts"),
        "export const resource = 1;\n",
    );
    assert!(!drift(), "new generated source must fail drift");
    git(directory, &["add", "newResource.ts"]);
    let commit = Command::new("git")
        .args(["commit", "-qm", "generated"])
        .current_dir(directory)
        .envs(git_env())
        .envs(identity)
        .status()
        .unwrap();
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
}

// ---------------------------------------------------------------------------
// Node.js package.
// ---------------------------------------------------------------------------

fn package() -> Value {
    read_json(&root().join("sdk/nodejs/package.json"))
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
    assert!(at(&package, &["scripts", "build"])
        .as_str()
        .unwrap()
        .contains("bin/package.json"));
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
    for name in ["awsAccessKeyId", "awsSecretAccessKey", "secret"] {
        assert!(!required.contains(&Value::str(name)), "{name} is required");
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

fn node_token_input(args: &str, environment: &str) -> String {
    let source = read(&root().join("sdk/nodejs/provider.ts"));
    let lines: Vec<&str> = source
        .lines()
        .filter(|line| line.contains("resourceInputs[\"token\"]") || line.contains("const token ="))
        .collect();
    assert!(!lines.is_empty());
    let program = format!(
        "const pulumi = {{ secret: value => ({{ secret: value }}) }};\n\
         const utilities = {{ getEnv: () => {environment} ?? undefined }};\n\
         const args = {args};\n\
         const resourceInputs = {{}};\n{{\n{}\n}}\n\
         process.stdout.write(JSON.stringify(resourceInputs.token ?? null));\n",
        lines.join("\n")
    );
    let output = Command::new("node")
        .args(["-e", program.as_str()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn node_environment_token_is_secret() {
    if !have("node") {
        eprintln!("skipped: node is required to evaluate the generated constructor");
        return;
    }
    assert_eq!(
        node_token_input("{}", "\"environment\""),
        r#"{"secret":"environment"}"#
    );
    assert_eq!(
        node_token_input(r#"{"token": "argument"}"#, "\"environment\""),
        r#"{"secret":"argument"}"#
    );
    assert_eq!(node_token_input("{}", "null"), "null");
}
