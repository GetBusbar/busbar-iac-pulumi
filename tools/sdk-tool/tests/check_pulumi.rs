//! Reject incompatible external generators before they can rewrite the SDKs.

mod common;

use common::*;
use sdk_tool::check_pulumi::{check_version, pulumi_version, required_version};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn expected() -> String {
    required_version(&root().join("provider/go.mod")).unwrap()
}

/// A `pulumi` script in its own directory `name` under `directory`; that directory, as a PATH value.
fn script(directory: &Path, name: &str, body: &str, mode: u32) -> std::path::PathBuf {
    let bin = directory.join(name);
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("pulumi");
    write(&path, &format!("#!/bin/sh\n{body}\n"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    bin
}

#[test]
fn pinned_version_is_a_release() {
    let version = expected();
    assert!(version.starts_with("v3."), "{version}");
}

#[test]
fn generator_version() {
    let expected = expected();
    let temporary = temp();
    let matching = script(
        temporary.path(),
        "matching",
        &format!("echo {expected}"),
        0o755,
    );
    assert_eq!(
        pulumi_version(Some(matching.as_os_str())),
        Ok(expected.clone())
    );
    assert_eq!(
        check_version(&expected, pulumi_version(Some(matching.as_os_str()))),
        Ok(())
    );
    let older = script(temporary.path(), "older", "echo v0.0.0", 0o755);
    let failing = script(temporary.path(), "failing", "exit 1", 0o755);
    let missing = temporary.path().join("missing");
    std::fs::create_dir_all(&missing).unwrap();
    for program in [older.as_os_str(), failing.as_os_str(), missing.as_os_str()] {
        let message = check_version(&expected, pulumi_version(Some(program))).unwrap_err();
        assert!(message.contains(&expected), "{message}");
        assert!(message.contains("Install that version"), "{message}");
    }
    let message = check_version(&expected, pulumi_version(Some(missing.as_os_str()))).unwrap_err();
    assert!(message.contains("unavailable ("), "{message}");
}

#[test]
fn unrunnable_cli_reports_the_launch_error() {
    let expected = expected();
    let temporary = temp();
    let unrunnable = script(temporary.path(), "unrunnable", "echo never", 0o644);
    let message =
        check_version(&expected, pulumi_version(Some(unrunnable.as_os_str()))).unwrap_err();
    assert!(message.contains("Permission denied"), "{message}");
}

#[test]
fn missing_pulumi_pin_is_reported() {
    let temporary = temp();
    let module = temporary.path().join("go.mod");
    write(
        &module,
        "module example.test\n\nrequire github.com/pulumi/pulumi/sdk/v3 v3.1.0\n",
    );
    let error = required_version(&module).unwrap_err();
    assert!(error.contains("github.com/pulumi/pulumi/pkg/v3"), "{error}");
}

#[test]
fn pin_is_read_from_a_require_line() {
    let temporary = temp();
    let module = temporary.path().join("go.mod");
    write(
        &module,
        "module example.test\n\nrequire (\n\tgithub.com/pulumi/pulumi/pkg/v3x v9.9.9\n\tgithub.com/pulumi/pulumi/pkg/v3 v3.7.1 // indirect\n)\n",
    );
    assert_eq!(required_version(&module), Ok("v3.7.1".to_string()));
}

#[test]
fn command_line() {
    let output = Command::new(env!("CARGO_BIN_EXE_sdk-tool"))
        .args(["check-pulumi", "--required-version"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    assert_eq!(printed, expected().strip_prefix('v').unwrap());
}

#[test]
fn command_line_rejects_unexpected_arguments() {
    let temporary = temp();
    let matching = script(
        temporary.path(),
        "matching",
        &format!("echo {}", expected()),
        0o755,
    );
    for args in [&["--require-version"][..], &["--required-version", "extra"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_sdk-tool"))
            .arg("check-pulumi")
            .args(args)
            .env("PATH", &matching)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("check-pulumi: error: unexpected arguments"));
        assert!(stderr.contains("usage: check-pulumi [--required-version]"));
        for arg in args {
            assert!(stderr.contains(*arg), "{stderr}");
        }
    }
}

#[test]
fn pin_ignores_lookalike_modules_and_other_directives() {
    let temporary = temp();
    let module = temporary.path().join("go.mod");
    write(
        &module,
        "module example.test\n\nexclude github.com/pulumi/pulumi/pkg/v3 v3.0.1\nreplace (\n\tgithub.com/pulumi/pulumi/pkg/v3 v3.0.2 => ../pkg\n)\nrequire example.test/github.com/pulumi/pulumi/pkg/v3 v3.0.3\nrequire github.com/pulumi/pulumi/pkg/v3 v3.7.1\n",
    );
    assert_eq!(required_version(&module), Ok("v3.7.1".to_string()));
}

#[test]
fn ambiguous_pin_is_rejected() {
    let temporary = temp();
    let module = temporary.path().join("go.mod");
    write(
        &module,
        "module example.test\n\nrequire github.com/pulumi/pulumi/pkg/v3 v3.7.1\nrequire (\n\tgithub.com/pulumi/pulumi/pkg/v3 v3.8.0\n)\n",
    );
    let error = required_version(&module).unwrap_err();
    assert!(error.contains("more than once"), "{error}");
}
