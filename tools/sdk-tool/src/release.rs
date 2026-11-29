//! Build provider assets and publish the generated Go SDK (not yet ported).

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const TARGETS: [(&str, &str); 6] = [
    ("linux", "amd64"),
    ("linux", "arm64"),
    ("darwin", "amd64"),
    ("darwin", "arm64"),
    ("windows", "amd64"),
    ("windows", "arm64"),
];

#[derive(Debug)]
pub enum Error {
    Refusal(String),
    Command {
        args: Vec<String>,
        code: Option<i32>,
        stderr: String,
    },
    Failure(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Clone, Debug)]
pub struct Cmd {
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub quiet: bool,
}

impl Cmd {
    pub fn starts_with(&self, _prefix: &[&str]) -> bool {
        todo!("not yet ported")
    }

    pub fn is(&self, _args: &[&str]) -> bool {
        todo!("not yet ported")
    }

    pub fn env_var(&self, _key: &str) -> Option<&str> {
        todo!("not yet ported")
    }

    pub fn after(&self, _flag: &str) -> Option<&str> {
        todo!("not yet ported")
    }

    pub fn last(&self) -> &str {
        todo!("not yet ported")
    }
}

pub trait Runner {
    fn run(&mut self, cmd: &Cmd) -> Result<String, Error>;
}

impl<F: FnMut(&Cmd) -> Result<String, Error>> Runner for F {
    fn run(&mut self, cmd: &Cmd) -> Result<String, Error> {
        self(cmd)
    }
}

#[derive(Clone, Debug, Default)]
pub struct System {
    pub env: Vec<(String, String)>,
}

impl Runner for System {
    fn run(&mut self, _cmd: &Cmd) -> Result<String, Error> {
        Err(Error::Failure("not yet ported".to_string()))
    }
}

pub fn validate_version(_version: &str) -> Result<(), Error> {
    Err(Error::Failure("not yet ported".to_string()))
}

pub fn archive_name(_version: &str, _system: &str, _arch: &str) -> String {
    todo!("not yet ported")
}

pub struct Release<R: Runner> {
    pub root: PathBuf,
    pub runner: R,
}

impl<R: Runner> Release<R> {
    pub fn new(root: impl Into<PathBuf>, runner: R) -> Self {
        Release {
            root: root.into(),
            runner,
        }
    }

    pub fn prepare(&mut self, _version: &str) -> Result<(), Error> {
        Err(Error::Failure("not yet ported".to_string()))
    }

    pub fn archives(&mut self, _version: &str, _destination: &Path) -> Result<(), Error> {
        Err(Error::Failure("not yet ported".to_string()))
    }

    pub fn publish_sdk(&mut self, _version: &str) -> Result<String, Error> {
        Err(Error::Failure("not yet ported".to_string()))
    }

    pub fn publish_provider(&mut self, _version: &str, _destination: &Path) -> Result<(), Error> {
        Err(Error::Failure("not yet ported".to_string()))
    }
}

pub fn cli<R: Runner>(
    _args: &[String],
    _release: &mut Release<R>,
    _out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let _ = writeln!(err, "release: not yet ported");
    1
}
