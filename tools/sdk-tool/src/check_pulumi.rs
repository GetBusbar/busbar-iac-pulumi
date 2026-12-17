//! Keep the external SDK generator aligned with the provider's Pulumi pin.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const PIN: &str = "github.com/pulumi/pulumi/pkg/v3";

/// The version `go_mod` pins for github.com/pulumi/pulumi/pkg/v3, e.g. "v3.251.0".
pub fn required_version(go_mod: &Path) -> Result<String, String> {
    let text =
        fs::read_to_string(go_mod).map_err(|error| format!("{}: {error}", go_mod.display()))?;
    find_pin(&text).map_err(|error| format!("{} {error}", go_mod.display()))
}

/// The version of the exact `PIN` module in `require` directives; other
/// directives and modules whose paths merely contain `PIN` are ignored.
fn find_pin(text: &str) -> Result<String, String> {
    let mut block: Option<&str> = None;
    let mut versions = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.split("//").next().unwrap_or("");
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let requirement = match (block, tokens.as_slice()) {
            (Some(_), [")"]) => {
                block = None;
                None
            }
            (Some("require"), [module, version, ..]) => Some((*module, *version)),
            (Some(_), _) => None,
            (None, [directive, "("]) => {
                block = Some(*directive);
                None
            }
            (None, ["require", module, version, ..]) => Some((*module, *version)),
            (None, _) => None,
        };
        if let Some((module, version)) = requirement {
            if module == PIN && version.len() > 1 && version.starts_with('v') {
                versions.push(version.to_string());
            }
        }
    }
    match versions.as_slice() {
        [version] => Ok(version.clone()),
        [] => Err(format!("does not pin {PIN}")),
        _ => Err(format!(
            "requires {PIN} more than once: {}",
            versions.join(", ")
        )),
    }
}

/// Run `pulumi version`; Err describes why no version is available. The program is always `pulumi`,
/// looked up on `search` when given (a PATH value; tests) or else on this process's PATH.
pub fn pulumi_version(search: Option<&OsStr>) -> Result<String, String> {
    let mut command = Command::new("pulumi");
    if let Some(search) = search {
        command.env("PATH", search);
    }
    let output = command
        .arg("version")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("`pulumi version` failed: {}", output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Ok when `actual` is exactly `expected`; Err is the operator message.
pub fn check_version(expected: &str, actual: Result<String, String>) -> Result<(), String> {
    let actual = actual.unwrap_or_else(|error| format!("unavailable ({error})"));
    if actual == expected {
        return Ok(());
    }
    Err(format!(
        "SDK generation requires Pulumi CLI {expected} (provider/go.mod); found {actual}. \
         Install that version and put it on PATH."
    ))
}

/// `check-pulumi [--required-version]`, returning the process exit code.
pub fn cli(args: &[String], root: &Path, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let print_required = match args {
        [] => false,
        [flag] if flag == "--required-version" => true,
        _ => {
            let _ = writeln!(
                err,
                "usage: check-pulumi [--required-version]\ncheck-pulumi: error: unexpected arguments {args:?}"
            );
            return 2;
        }
    };
    let go_mod = root.join("provider/go.mod");
    let expected = match required_version(&go_mod) {
        Ok(version) => version,
        Err(error) => {
            let _ = writeln!(err, "check-pulumi: {error}");
            return 1;
        }
    };
    if print_required {
        if let Err(error) = writeln!(out, "{}", expected.strip_prefix('v').unwrap_or(&expected)) {
            let _ = writeln!(err, "check-pulumi: {error}");
            return 1;
        }
        return 0;
    }
    match check_version(&expected, pulumi_version(None)) {
        Ok(()) => 0,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            1
        }
    }
}
