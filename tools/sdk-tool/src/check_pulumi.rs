//! Keep the external SDK generator aligned with the provider's Pulumi pin (not yet ported).

use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;

pub const PIN: &str = "github.com/pulumi/pulumi/pkg/v3";

pub fn required_version(_go_mod: &Path) -> Result<String, String> {
    Err("not yet ported".to_string())
}

pub fn pulumi_version(_program: &OsStr) -> Result<String, String> {
    Err("not yet ported".to_string())
}

pub fn check_version(_expected: &str, _actual: Result<String, String>) -> Result<(), String> {
    Err("not yet ported".to_string())
}

pub fn cli(_args: &[String], _root: &Path, _out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "check-pulumi: not yet ported");
    1
}
