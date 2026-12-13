use sdk_tool::release::{Release, System};
use sdk_tool::{check_pulumi, prepare, release, repo_root};
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: sdk-tool <command>
  check-pulumi [--required-version]   check (or print) the Pulumi CLI version provider/go.mod pins
  prepare-go DIR                      post-process the generated Go SDK
  prepare-nodejs DIR                  post-process the generated Node.js SDK
  prepare-python DIR                  post-process the generated Python SDK
  release ACTION VERSION [--destination DIR] [--github-repo OWNER/REPO]
                                      validate | prepare | archives | publish-sdk | publish-provider";

fn prepare_sdk(command: &str, args: &[OsString], step: fn(&Path) -> Result<(), String>) -> u8 {
    let [directory] = args else {
        eprintln!("usage: sdk-tool {command} DIR");
        return 2;
    };
    match step(Path::new(directory)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("sdk-tool {command}: {error}");
            1
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let root = repo_root();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let code = match args.first().and_then(|arg| arg.to_str()) {
        Some("check-pulumi") => {
            let Some(text) = args[1..]
                .iter()
                .map(|arg| arg.to_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
            else {
                eprintln!("sdk-tool check-pulumi: arguments must be valid UTF-8");
                return ExitCode::from(2);
            };
            check_pulumi::cli(&text, &root, &mut out, &mut err)
        }
        Some("prepare-go") => i32::from(prepare_sdk("prepare-go", &args[1..], prepare::prepare_go)),
        Some("prepare-nodejs") => i32::from(prepare_sdk(
            "prepare-nodejs",
            &args[1..],
            prepare::prepare_nodejs,
        )),
        Some("prepare-python") => i32::from(prepare_sdk(
            "prepare-python",
            &args[1..],
            prepare::prepare_python,
        )),
        Some("release") => {
            let mut releaser = Release::new(root, System::default());
            release::cli(&args[1..], &mut releaser, &mut out, &mut err)
        }
        None if args.first().is_some_and(|arg| arg.to_str().is_none()) => {
            eprintln!("sdk-tool: command must be valid UTF-8");
            2
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
