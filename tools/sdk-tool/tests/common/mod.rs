#![allow(dead_code)]

use sdk_tool::json::{self, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use sdk_tool::temp::TempDir;

pub fn root() -> PathBuf {
    sdk_tool::repo_root()
}

pub fn temp() -> TempDir {
    TempDir::new("sdk-tool-test-").expect("temporary directory")
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
}

pub fn read_json(path: &Path) -> Value {
    json::parse(&read(path)).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn schema() -> Value {
    read_json(&root().join("provider/cmd/pulumi-resource-busbar/schema-embed.json"))
}

/// Follow a chain of object keys.
pub fn at<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    let mut current = value;
    for key in keys {
        current = current
            .get(key)
            .unwrap_or_else(|| panic!("missing key {key:?} in {keys:?}"));
    }
    current
}

/// Copy a tree, skipping entries named in `ignore` at any depth.
pub fn copy_tree(source: &Path, destination: &Path, ignore: &[&str]) {
    fs::create_dir_all(destination).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if ignore.iter().any(|skip| name == **skip) {
            continue;
        }
        let target = destination.join(&name);
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target, ignore);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Every file under `directory` and its bytes.
pub fn snapshot(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            } else {
                files.insert(entry.path(), fs::read(entry.path()).unwrap());
            }
        }
    }
    files
}

/// Files under `directory` with `extension`, recursively.
pub fn files_with_extension(directory: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|found| found == extension) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

pub fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

pub const ISOLATED_GIT_ENV_VARS: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
];

/// Environment that keeps fixture repositories free of developer config, hooks and ignores.
pub fn git_env() -> Vec<(String, String)> {
    [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "core.excludesFile"),
        ("GIT_CONFIG_VALUE_0", "/dev/null"),
    ]
    .iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

pub fn git_env_remove() -> Vec<String> {
    ISOLATED_GIT_ENV_VARS
        .iter()
        .map(|key| (*key).to_string())
        .collect()
}

pub fn isolate_git(command: &mut Command) -> &mut Command {
    for key in ISOLATED_GIT_ENV_VARS {
        command.env_remove(key);
    }
    command.envs(git_env())
}

pub fn git(directory: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.args(args).current_dir(directory);
    isolate_git(&mut command);
    let output = command.output().expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}
