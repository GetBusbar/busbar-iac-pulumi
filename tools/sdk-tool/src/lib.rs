//! SDK generation checks, post-processing and release steps for the Busbar
//! Pulumi provider. Std only: `git`, `go`, `gh` and `gzip` do the external work.

pub mod archive;
pub mod check_pulumi;
pub mod json;
pub mod prepare;
pub mod release;
pub mod sha256;
pub mod temp;

use std::path::PathBuf;

/// The repository checkout this tool was built from (tools/sdk-tool/../..).
pub fn repo_root() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap_or(root)
}
