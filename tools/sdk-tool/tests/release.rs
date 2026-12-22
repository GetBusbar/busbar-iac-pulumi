//! Exercise release behavior with local Git remotes and fake compiler/API calls.

mod common;

use common::*;
use sdk_tool::archive::{check_executable, write_tar_gz, Member};
use sdk_tool::json::{self, Value};
use sdk_tool::release::{
    archive_name, checksum_line, cli, validate_version, Cmd, Error, Release, Runner, System,
    ASSET_CHUNK_SIZE, TARGETS,
};
use sdk_tool::sha256;

const VALID_SCHEMA: &str = r#"{"name":"busbar","provider":{},"resources":{"busbar:index/config:Config":{},"busbar:index/hook:Hook":{},"busbar:index/virtualKey:VirtualKey":{}},"functions":{"busbar:index/getInfo:getInfo":{}}}"#;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Fix a closure's signature so it can serve as a Runner.
fn mock<F: FnMut(&Cmd) -> Result<String, Error>>(runner: F) -> F {
    runner
}

fn system() -> System {
    System {
        env: git_env(),
        env_remove: git_env_remove(),
    }
}

fn ok(text: &str) -> Result<String, Error> {
    Ok(text.to_string())
}

fn command_error(cmd: &Cmd, stderr: &str) -> Result<String, Error> {
    Err(Error::Command {
        args: cmd.args.clone(),
        code: Some(1),
        stderr: stderr.to_string(),
    })
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T, Error>, needle: &str) {
    match result {
        Err(Error::Refusal(message)) => {
            assert!(message.contains(needle), "{message:?} lacks {needle:?}")
        }
        other => panic!("expected a refusal containing {needle:?}, got {other:?}"),
    }
}

struct Fixture {
    temporary: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let temporary = temp();
        let root = temporary.path().join("repo");
        fs::create_dir(&root).unwrap();
        Fixture { temporary, root }
    }

    fn write(&self, name: &str, contents: &str) {
        write(&self.root.join(name), contents);
    }

    fn read(&self, name: &str) -> String {
        read(&self.root.join(name))
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.root, args)
    }

    fn release(&self) -> Release<System> {
        Release::new(&self.root, system())
    }

    fn sdk_tag(&self) -> String {
        self.git(&["ls-remote", "origin", "refs/tags/sdk/v0.2.0"])
    }

    fn init(&self) {
        self.write(
            "sdk/go.mod",
            "module github.com/getbusbar/pulumi-busbar/sdk\n",
        );
        self.write(
            "sdk/nodejs/package.json",
            r#"{"name":"@getbusbar/pulumi-busbar","version":"${VERSION}","pulumi":{"resource":true,"name":"busbar","version":"${VERSION}","server":"github://api.github.com/getbusbar"}}"#,
        );
        self.write("sdk/python/setup.py", "VERSION = \"0.2.0\"\n");
        for path in [
            "sdk/python/pulumi_busbar/pulumi-plugin.json",
            "sdk/go/busbar/pulumi-plugin.json",
        ] {
            self.write(
                path,
                r#"{"name":"busbar","server":"github://api.github.com/getbusbar"}"#,
            );
        }
        self.write(
            "sdk/go/busbar/internal/pulumiVersion.go",
            "var SdkVersion semver.Version = semver.Version{}\n",
        );
        self.write(
            "provider/cmd/pulumi-resource-busbar/schema-embed.json",
            VALID_SCHEMA,
        );
        self.write(".gitignore", "sdk/nodejs/bin/\nsdk/nodejs/*.tgz\n");
        self.git(&["init", "-q"]);
        self.git(&["config", "user.name", "Fixture"]);
        self.git(&["config", "user.email", "fixture@example.test"]);
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "Release source"]);
        self.git(&["tag", "v0.2.0"]);
        let remote = self.temporary.path().join("remote.git");
        git(
            self.temporary.path(),
            &["init", "--bare", "-q", remote.to_str().unwrap()],
        );
        self.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        self.git(&["push", "-q", "origin", "refs/tags/v0.2.0"]);
    }

    /// Real deterministic provider archives and a matching SHA256SUMS.
    fn provider_assets(&self) -> (PathBuf, Vec<String>) {
        let directory = self.root.join("dist");
        fs::create_dir(&directory).unwrap();
        let scratch = temp();
        let license = scratch.path().join("LICENSE");
        fs::write(&license, b"Apache-2.0\n").unwrap();
        let mut names = Vec::new();
        let mut sums = String::new();
        for (system, arch) in TARGETS {
            let name = archive_name("0.2.0", system, arch);
            let binary_name = if system == "windows" {
                "pulumi-resource-busbar.exe"
            } else {
                "pulumi-resource-busbar"
            };
            let binary_path = scratch
                .path()
                .join(format!("{system}-{arch}-{binary_name}"));
            fs::write(
                &binary_path,
                executable(system, arch, format!("fixture {name}").as_bytes()),
            )
            .unwrap();
            let archive_path = directory.join(&name);
            write_tar_gz(
                &archive_path,
                &[
                    Member {
                        name: binary_name,
                        path: &binary_path,
                        mode: 0o755,
                    },
                    Member {
                        name: "LICENSE",
                        path: &license,
                        mode: 0o644,
                    },
                ],
            )
            .unwrap();
            sums.push_str(&checksum_line(&archive_path).unwrap());
            names.push(name);
        }
        fs::write(directory.join("SHA256SUMS"), sums).unwrap();
        names.push("SHA256SUMS".to_string());
        (directory, names)
    }

    fn stamped_files(&self) -> BTreeMap<String, String> {
        [
            "sdk/nodejs/package.json",
            "sdk/python/pulumi_busbar/pulumi-plugin.json",
            "sdk/go/busbar/pulumi-plugin.json",
            "sdk/go/busbar/internal/pulumiVersion.go",
        ]
        .iter()
        .map(|name| (name.to_string(), self.read(name)))
        .collect()
    }
}

/// A minimal 64-bit executable header for `system`/`arch` followed by `payload`.
fn executable(system: &str, arch: &str, payload: &[u8]) -> Vec<u8> {
    let mut bytes = match system {
        "linux" => {
            let mut elf = vec![0u8; 64 + 56];
            elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            elf[16] = 2; // ET_EXEC
            let machine: u16 = if arch == "amd64" { 0x3e } else { 0xb7 };
            elf[18..20].copy_from_slice(&machine.to_le_bytes());
            elf[20] = 1;
            elf[24..32].copy_from_slice(&0x400078u64.to_le_bytes());
            elf[32] = 64; // Program header offset
            elf[52] = 64;
            elf[54] = 56;
            elf[56] = 1;
            elf[64] = 1; // PT_LOAD
            elf[68] = 5; // PF_R | PF_X
            elf[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
            let size = (elf.len() + payload.len()) as u64;
            elf[96..104].copy_from_slice(&size.to_le_bytes());
            elf[104..112].copy_from_slice(&size.to_le_bytes());
            elf
        }
        "darwin" => {
            let entry_size = if arch == "amd64" { 184 } else { 24 };
            let mut macho = vec![0u8; 32 + 72 + entry_size];
            macho[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
            let cpu: u32 = if arch == "amd64" {
                0x0100_0007
            } else {
                0x0100_000c
            };
            macho[4..8].copy_from_slice(&cpu.to_le_bytes());
            macho[12] = 2; // MH_EXECUTE
            macho[16] = 2;
            macho[20..24].copy_from_slice(&((72 + entry_size) as u32).to_le_bytes());
            macho[32] = 0x19; // LC_SEGMENT_64
            macho[36] = 72;
            macho[40..46].copy_from_slice(b"__TEXT");
            let entry = macho.len() as u64;
            let base = 0x1_0000_0000u64;
            let size = entry + payload.len() as u64;
            macho[56..64].copy_from_slice(&base.to_le_bytes());
            macho[64..72].copy_from_slice(&size.to_le_bytes());
            macho[80..88].copy_from_slice(&size.to_le_bytes());
            macho[88] = 5;
            macho[92] = 5;
            macho[108] = entry_size as u8;
            if arch == "amd64" {
                macho[104] = 5; // LC_UNIXTHREAD
                macho[112] = 4;
                macho[116] = 42;
                macho[248..256].copy_from_slice(&(base + entry).to_le_bytes());
            } else {
                macho[104..108].copy_from_slice(&0x8000_0028u32.to_le_bytes()); // LC_MAIN
                macho[112..120].copy_from_slice(&entry.to_le_bytes());
            }
            macho
        }
        "windows" => {
            let section_alignment = 0x1000u32;
            let file_alignment = 0x200u32;
            let virtual_size = payload.len() as u32;
            let raw_size = virtual_size.next_multiple_of(file_alignment);
            let image_size = section_alignment + virtual_size.next_multiple_of(section_alignment);
            let mut pe = vec![0u8; (file_alignment + raw_size) as usize];
            pe[..2].copy_from_slice(b"MZ");
            pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            pe[0x80..0x84].copy_from_slice(b"PE\0\0");
            let machine: u16 = if arch == "amd64" { 0x8664 } else { 0xaa64 };
            pe[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            pe[0x86] = 1; // One section
            pe[0x94] = 240;
            pe[0x96] = 2; // IMAGE_FILE_EXECUTABLE_IMAGE
            pe[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes()); // PE32+
            pe[0xa8..0xac].copy_from_slice(&section_alignment.to_le_bytes()); // Entry RVA
            pe[0xb8..0xbc].copy_from_slice(&section_alignment.to_le_bytes());
            pe[0xbc..0xc0].copy_from_slice(&file_alignment.to_le_bytes());
            pe[0xd0..0xd4].copy_from_slice(&image_size.to_le_bytes()); // SizeOfImage
            pe[0xd4..0xd8].copy_from_slice(&file_alignment.to_le_bytes()); // SizeOfHeaders
            pe[0x188..0x18d].copy_from_slice(b".text");
            pe[0x190..0x194].copy_from_slice(&virtual_size.to_le_bytes());
            pe[0x194..0x198].copy_from_slice(&section_alignment.to_le_bytes());
            pe[0x198..0x19c].copy_from_slice(&raw_size.to_le_bytes());
            pe[0x19c..0x1a0].copy_from_slice(&file_alignment.to_le_bytes());
            pe[0x1af] = 0x60; // Read and execute
            pe[file_alignment as usize..][..payload.len()].copy_from_slice(payload);
            return pe;
        }
        other => panic!("unexpected system {other}"),
    };
    bytes.extend_from_slice(payload);
    bytes
}

/// The tag/API answers every provider-publication test shares.
fn tagged(cmd: &Cmd) -> Option<Result<String, Error>> {
    if cmd.starts_with(&["git", "remote", "get-url"]) {
        return Some(ok("https://github.com/GetBusbar/pulumi-busbar.git"));
    }
    if cmd.starts_with(&[
        "gh",
        "api",
        "--hostname",
        "github.com",
        "repos/GetBusbar/pulumi-busbar/git/ref/tags/v0.2.0",
    ]) {
        assert_eq!(cmd.after("--jq"), Some(".object.sha"));
        return Some(ok("source"));
    }
    if cmd.starts_with(&["git", "rev-parse"]) {
        return Some(ok("source"));
    }
    None
}

#[test]
fn sdk_tag_commits_versioned_sources_and_never_moves_existing_tag() {
    let f = Fixture::new();
    f.init();
    let source = f.git(&["rev-parse", "HEAD"]);
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.write("sdk/nodejs/bin/index.js", "build output");
    f.write("sdk/nodejs/package.tgz", "packed output");
    f.write("unrelated", "do not publish");
    f.git(&["add", "unrelated"]);
    release.publish_sdk("0.2.0").unwrap();
    let remote = f.sdk_tag().split_whitespace().next().unwrap().to_string();
    assert_ne!(remote, source);
    assert_eq!(f.git(&["rev-parse", "refs/tags/v0.2.0"]), source);
    assert_eq!(f.git(&["rev-parse", &format!("{remote}^")]), source);
    let package =
        json::parse(&f.git(&["show", &format!("{remote}:sdk/nodejs/package.json")])).unwrap();
    assert_eq!(
        package.get("version").and_then(Value::as_str),
        Some("0.2.0")
    );
    assert_eq!(
        package
            .get("pulumi")
            .and_then(|pulumi| pulumi.get("version"))
            .and_then(Value::as_str),
        Some("0.2.0")
    );
    assert!(f
        .git(&[
            "show",
            &format!("{remote}:sdk/go/busbar/internal/pulumiVersion.go")
        ])
        .contains("semver.MustParse(\"0.2.0\")"));
    let expected = Value::Object(vec![
        ("name".to_string(), Value::str("busbar")),
        (
            "server".to_string(),
            Value::str("github://api.github.com/getbusbar"),
        ),
        ("version".to_string(), Value::str("0.2.0")),
    ]);
    for manifest in [
        "sdk/python/pulumi_busbar/pulumi-plugin.json",
        "sdk/go/busbar/pulumi-plugin.json",
    ] {
        let published = json::parse(&f.git(&["show", &format!("{remote}:{manifest}")])).unwrap();
        assert_eq!(published, expected, "{manifest}");
    }
    let paths = f.git(&["ls-tree", "-r", "--name-only", &remote]);
    for absent in ["unrelated", "index.js", "package.tgz"] {
        assert!(!paths.contains(absent), "{absent} published");
    }
    release.publish_sdk("0.2.0").unwrap(); // identical retry reuses the existing tag
    f.write(
        "sdk/go.mod",
        "module github.com/getbusbar/pulumi-busbar/sdk\n\ngo 1.26\n",
    );
    refused(release.publish_sdk("0.2.0"), "sdk/go.mod");
    f.git(&["checkout", "--", "sdk/go.mod"]);
    f.write(
        "provider/cmd/pulumi-resource-busbar/schema-embed.json",
        r#"{"changed":true}"#,
    );
    refused(release.publish_sdk("0.2.0"), "refusing to replace");
    assert_eq!(f.sdk_tag().split_whitespace().next(), Some(remote.as_str()));
}

fn gunzip(path: &Path) -> Vec<u8> {
    let output = Command::new("gzip").arg("-dc").arg(path).output().unwrap();
    assert!(output.status.success());
    output.stdout
}

fn field(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn octal(bytes: &[u8]) -> u64 {
    u64::from_str_radix(&field(bytes), 8).unwrap()
}

struct TarMember {
    name: String,
    mode: u64,
    uid: u64,
    gid: u64,
    mtime: u64,
    uname: String,
    gname: String,
}

fn tar_members(tar: &[u8]) -> Vec<TarMember> {
    let mut members = Vec::new();
    let mut offset = 0;
    while offset + 512 <= tar.len() && tar[offset..offset + 512].iter().any(|&byte| byte != 0) {
        let header = &tar[offset..offset + 512];
        let stored: u32 = octal(&header[148..156]) as u32;
        let computed: u32 = header
            .iter()
            .enumerate()
            .map(|(index, &byte)| {
                if (148..156).contains(&index) {
                    32
                } else {
                    u32::from(byte)
                }
            })
            .sum();
        assert_eq!(stored, computed, "tar header checksum");
        let size = octal(&header[124..136]) as usize;
        members.push(TarMember {
            name: field(&header[..100]),
            mode: octal(&header[100..108]),
            uid: octal(&header[108..116]),
            gid: octal(&header[116..124]),
            mtime: octal(&header[136..148]),
            uname: field(&header[265..297]),
            gname: field(&header[297..329]),
        });
        offset += 512 + size.div_ceil(512) * 512;
    }
    assert_eq!(tar.len() % 10240, 0, "tar is padded to whole records");
    members
}

#[test]
fn archives_match_downloader_layout_and_checksums() {
    let binary_bytes = |system: &str, arch: &str| format!("{system}/{arch}\0").repeat(300);
    let f = Fixture::new();
    f.write("LICENSE", "license");
    f.write(
        "provider/cmd/pulumi-resource-busbar/schema-embed.json",
        VALID_SCHEMA,
    );
    let calls: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    let root = f.root.clone();
    let directory = f.root.join("dist");
    let names = |directory: &Path| -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    };
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "status"]) || cmd.starts_with(&["git", "ls-files"]) {
                return ok("");
            }
            if cmd.starts_with(&["git"]) {
                return ok("source");
            }
            assert!(cmd.after("-ldflags").unwrap().contains(
                "-X github.com/getbusbar/pulumi-busbar/provider/pkg/version.Version=0.2.0"
            ));
            assert_eq!(cmd.last(), "./cmd/pulumi-resource-busbar");
            assert!(cmd.args.iter().any(|arg| arg == "-mod=readonly"));
            assert_eq!(cmd.env_var("GOWORK"), Some("off"));
            assert_eq!(cmd.env_var("GOFLAGS"), Some("-trimpath"));
            let system = cmd.env_var("GOOS").unwrap().to_string();
            let arch = cmd.env_var("GOARCH").unwrap().to_string();
            match arch.as_str() {
                "amd64" => assert_eq!(cmd.env_var("GOAMD64"), Some("v1")),
                "arm64" => assert_eq!(cmd.env_var("GOARM64"), Some("v8.0")),
                other => panic!("unexpected GOARCH {other}"),
            }
            assert_eq!(cmd.cwd, root.join("provider"));
            assert_eq!(cmd.env_var("CGO_ENABLED"), Some("0"));
            fs::write(cmd.after("-o").unwrap(), binary_bytes(&system, &arch)).unwrap();
            calls.borrow_mut().push((system, arch));
            ok("")
        }),
    );
    release.archives("0.2.0", &directory).unwrap();
    let first = names(&directory);
    release.archives("0.2.0", &directory).unwrap();
    assert!(first == names(&directory), "archives are not reproducible");
    drop(release);
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 12);
    let built: BTreeSet<(String, String)> = calls.into_iter().collect();
    let targets: BTreeSet<(String, String)> = TARGETS
        .iter()
        .map(|(system, arch)| (system.to_string(), arch.to_string()))
        .collect();
    assert_eq!(built, targets);
    assert_eq!(TARGETS.len(), 6);
    let sums = read(&directory.join("SHA256SUMS"));
    let listed: Vec<&str> = sums
        .lines()
        .map(|line| line.split_whitespace().nth(1).unwrap())
        .collect();
    let expected: Vec<String> = TARGETS
        .iter()
        .map(|(system, arch)| archive_name("0.2.0", system, arch))
        .collect();
    assert_eq!(listed, expected);
    for (line, (system, arch)) in sums.lines().zip(TARGETS) {
        let (digest, name) = line.split_once("  ").unwrap();
        let path = directory.join(name);
        // Checked against the system tool, independently of the Rust SHA-256.
        let shasum = Command::new("shasum")
            .args(["-a", "256"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(shasum.status.success());
        let reference = String::from_utf8_lossy(&shasum.stdout);
        assert_eq!(reference.split_whitespace().next(), Some(digest), "{name}");
        let binary = if name.contains("windows") {
            "pulumi-resource-busbar.exe"
        } else {
            "pulumi-resource-busbar"
        };
        let compressed = fs::read(&path).unwrap();
        assert_eq!(&compressed[..2], &[0x1fu8, 0x8b], "{name} is gzip");
        assert_eq!(compressed[3] & 0x08, 0, "{name} stores no file name");
        assert_eq!(&compressed[4..8], &[0u8; 4], "{name} gzip mtime");
        let members = tar_members(&gunzip(&path));
        let member_names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        assert_eq!(member_names, [binary, "LICENSE"]);
        assert_eq!(members[0].mode, 0o755);
        assert_eq!(members[1].mode, 0o644);
        for member in &members {
            assert_eq!(
                (
                    member.uid,
                    member.gid,
                    member.uname.as_str(),
                    member.gname.as_str(),
                    member.mtime
                ),
                (0, 0, "", "", 0)
            );
        }
        // The system tar accepts the archive and extracts the same contents.
        let listing = Command::new("tar").arg("-tzf").arg(&path).output().unwrap();
        assert!(
            listing.status.success(),
            "{}",
            String::from_utf8_lossy(&listing.stderr)
        );
        let listed: Vec<String> = String::from_utf8_lossy(&listing.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(listed, [binary, "LICENSE"]);
        let extract = |member: &str| {
            let output = Command::new("tar")
                .arg("-xOzf")
                .arg(&path)
                .arg(member)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        assert_eq!(extract(binary), binary_bytes(system, arch).as_bytes());
        assert_eq!(
            extract("LICENSE"),
            fs::read(f.root.join("LICENSE")).unwrap()
        );
    }
}

const GH_REPO: &str = "github.com/GetBusbar/pulumi-busbar";
const RELEASE_API: &str = "repos/GetBusbar/pulumi-busbar/releases/42";

fn provider_metadata(names: &[String], draft: bool, rest: bool) -> String {
    let assets: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let id = index + 100;
            if rest {
                format!(r#"{{"name":"{name}","id":{id},"state":"uploaded"}}"#)
            } else {
                format!(
                    r#"{{"name":"{name}","apiUrl":"https://api.github.com/repos/GetBusbar/pulumi-busbar/releases/assets/{id}","state":"uploaded"}}"#
                )
            }
        })
        .collect();
    let (id, tag, draft_key, prerelease_key) = if rest {
        ("id", "tag_name", "draft", "prerelease")
    } else {
        ("databaseId", "tagName", "isDraft", "isPrerelease")
    };
    format!(
        r#"{{"{id}":42,"{tag}":"v0.2.0","{draft_key}":{draft},"{prerelease_key}":false,"assets":[{}]}}"#,
        assets.join(",")
    )
}

#[test]
fn provider_publication_verifies_tag_and_keeps_failed_uploads_in_draft() {
    for fail_upload in [false, true] {
        let f = Fixture::new();
        let (original, names) = f.provider_assets();
        let directory = f.root.join("release#candidate");
        fs::rename(original, &directory).unwrap();
        let original_first = fs::read(directory.join(&names[0])).unwrap();
        let created = Cell::new(false);
        let uploaded = RefCell::new(Vec::new());
        let uploaded_bytes = RefCell::new(BTreeMap::<String, Vec<u8>>::new());
        let final_inventory = Cell::new(false);
        let published = Cell::new(false);
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if let Some(answer) = tagged(cmd) {
                    return answer;
                }
                if cmd.starts_with(&["gh", "release"]) {
                    assert_eq!(cmd.after("--repo"), Some(GH_REPO));
                }
                if cmd.starts_with(&["gh", "release", "view"]) {
                    return if created.get() {
                        ok(&provider_metadata(&[], true, false))
                    } else {
                        command_error(cmd, "release not found\n")
                    };
                }
                if cmd.starts_with(&["gh", "release", "create"]) {
                    assert!(cmd.args.iter().any(|arg| arg == "--verify-tag"));
                    assert!(cmd.args.iter().any(|arg| arg == "--draft"));
                    created.set(true);
                    let replacement = f.root.join("rebuilt-archive");
                    fs::write(&replacement, "changed after staging").unwrap();
                    fs::rename(replacement, directory.join(&names[0])).unwrap();
                    return ok("");
                }
                if cmd.starts_with(&["gh", "release", "upload"]) {
                    let mut uploaded = uploaded.borrow_mut();
                    let name = &names[uploaded.len()];
                    assert_eq!(cmd.last(), name);
                    assert_eq!(cmd.cwd.parent(), directory.parent());
                    let bytes = fs::read(cmd.cwd.join(name)).unwrap();
                    assert_eq!(
                        bytes,
                        if uploaded.is_empty() {
                            original_first.clone()
                        } else {
                            fs::read(directory.join(name)).unwrap()
                        }
                    );
                    assert!(!cmd.args.iter().any(|arg| arg == "--clobber"));
                    if fail_upload {
                        return command_error(cmd, "upload failed");
                    }
                    uploaded_bytes.borrow_mut().insert(name.clone(), bytes);
                    uploaded.push(name.clone());
                    return ok("");
                }
                if let Some(path) = &cmd.stdout_file {
                    assert!(final_inventory.get());
                    let name = path.file_name().unwrap().to_str().unwrap();
                    fs::write(path, &uploaded_bytes.borrow()[name]).unwrap();
                    return ok("");
                }
                assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
                assert_eq!(*uploaded.borrow(), names);
                if cmd.after("--method") == Some("PATCH") {
                    assert!(final_inventory.get());
                    assert_eq!(cmd.after("-F"), Some("draft=false"));
                    assert_eq!(cmd.after("-f"), Some("make_latest=legacy"));
                    published.set(true);
                    return ok("");
                }
                final_inventory.set(true);
                ok(&provider_metadata(&names, true, true))
            }),
        )
        .with_stage_dir(&f.root);
        let result = release.publish_provider("0.2.0", &directory);
        assert!(created.get());
        assert_eq!(published.get(), !fail_upload);
        assert_eq!(final_inventory.get(), !fail_upload);
        if fail_upload {
            assert!(matches!(result, Err(Error::Command { .. })));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn provider_publication_checks_every_existing_asset_before_upload() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let name = &names[1]; // The first archive is missing on GitHub.
    let scratch = temp();
    let big_bin = scratch.path().join("pulumi-resource-busbar");
    let license = scratch.path().join("LICENSE");
    // Incompressible bytes ensure the compressed archive spans multiple ASSET_CHUNK_SIZE reads.
    let mut big_contents = Vec::with_capacity(ASSET_CHUNK_SIZE * 2 + 7);
    let mut state = 0x1234_5678_9abc_def0u64;
    for _ in 0..(ASSET_CHUNK_SIZE * 2 + 7) {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        big_contents.push((state >> 56) as u8);
    }
    fs::write(&big_bin, executable("linux", "arm64", &big_contents)).unwrap();
    fs::write(&license, b"Apache-2.0\n").unwrap();
    write_tar_gz(
        &directory.join(name),
        &[
            Member {
                name: "pulumi-resource-busbar",
                path: &big_bin,
                mode: 0o755,
            },
            Member {
                name: "LICENSE",
                path: &license,
                mode: 0o644,
            },
        ],
    )
    .unwrap();
    let sums: String = names[..names.len() - 1]
        .iter()
        .map(|name| checksum_line(&directory.join(name)).unwrap())
        .collect();
    fs::write(directory.join("SHA256SUMS"), sums).unwrap();
    let mut payload = fs::read(directory.join(name)).unwrap();
    assert!(payload.len() > ASSET_CHUNK_SIZE);
    *payload.last_mut().unwrap() ^= 0xff;

    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(std::slice::from_ref(name), true, false));
            }
            if let Some(path) = &cmd.stdout_file {
                assert!(cmd
                    .args
                    .iter()
                    .any(|arg| arg.ends_with("/releases/assets/100")));
                fs::write(path, &payload).unwrap();
                return ok("");
            }
            panic!("unexpected mutation: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "refusing to replace",
    );
}

#[test]
fn provider_publication_reuses_identical_assets() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let downloads = RefCell::new(Vec::<PathBuf>::new());
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&names, false, false));
            }
            if let Some(path) = &cmd.stdout_file {
                assert_eq!(cmd.after("--hostname"), Some("github.com"));
                let id: usize = cmd.args[4].rsplit('/').next().unwrap().parse().unwrap();
                assert!(downloads.borrow().iter().all(|prior| !prior.exists()));
                fs::copy(directory.join(&names[id - 100]), path).unwrap();
                downloads.borrow_mut().push(path.clone());
                return ok("");
            }
            panic!("unexpected mutation: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    release.publish_provider("0.2.0", &directory).unwrap();
    assert_eq!(downloads.borrow().len(), 7);
    assert!(downloads.borrow().iter().all(|path| !path.exists()));
}

#[test]
fn provider_publication_uses_explicit_github_repo_from_gitlab_checkout() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "remote", "get-url"]) {
                return ok("https://github.com/GetBusbar/busbar-iac-pulumi.git");
            }
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok("source");
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                assert_eq!(cmd.after("--repo"), Some("github.com/Other/provider"));
                return ok(&provider_metadata(&names, false, false)
                    .replace("GetBusbar/pulumi-busbar", "Other/provider"));
            }
            assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com"]));
            let endpoint = &cmd.args[4];
            if let Some(path) = &cmd.stdout_file {
                let id: usize = endpoint
                    .strip_prefix("repos/Other/provider/releases/assets/")
                    .unwrap()
                    .parse()
                    .unwrap();
                fs::copy(directory.join(&names[id - 100]), path).unwrap();
                return ok("");
            }
            assert_eq!(endpoint, "repos/Other/provider/git/ref/tags/v0.2.0");
            assert_eq!(cmd.after("--jq"), Some(".object.sha"));
            ok("source")
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "origin must point to a GitHub repository",
    );
    let args = [
        "publish-provider",
        "0.2.0",
        "--destination",
        directory.to_str().unwrap(),
        "--github-repo",
    ];
    for (repository, expected) in [
        ("https://github.com/Other/provider", 1),
        ("Other/provider", 0),
    ] {
        let mut err = Vec::new();
        let arguments = [args.as_slice(), &[repository]].concat();
        assert_eq!(
            cli(&arguments, &mut release, &mut Vec::new(), &mut err),
            expected,
            "{}",
            String::from_utf8_lossy(&err)
        );
        if expected != 0 {
            assert!(String::from_utf8_lossy(&err).contains("must be OWNER/REPO"));
        }
    }
}

#[test]
fn provider_publication_retries_starter_assets_only_on_drafts() {
    for (draft, state, completed_state) in [
        (true, "starter", "uploaded"),
        (true, "starter", "starter"),
        (false, "starter", "uploaded"),
        (true, "unknown", "uploaded"),
    ] {
        let f = Fixture::new();
        let (directory, names) = f.provider_assets();
        let checked = Cell::new(0);
        let deleted = Cell::new(false);
        let replaced = Cell::new(false);
        let published = Cell::new(false);
        let incomplete = &names[1];
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if let Some(answer) = tagged(cmd) {
                    return answer;
                }
                if cmd.starts_with(&["gh", "release", "view"]) {
                    return ok(&provider_metadata(&names, draft, false).replace(
                        r#"/assets/101","state":"uploaded""#,
                        &format!(r#"/assets/101","state":"{state}""#),
                    ));
                }
                assert!(
                    draft && state == "starter",
                    "unexpected call: {:?}",
                    cmd.args
                );
                if let Some(path) = &cmd.stdout_file {
                    if !deleted.get() {
                        assert_ne!(path.file_name().unwrap(), OsStr::new(incomplete));
                        checked.set(checked.get() + 1);
                    } else {
                        assert!(replaced.get());
                        assert_eq!(path.file_name().unwrap(), OsStr::new(incomplete));
                    }
                    fs::copy(directory.join(path.file_name().unwrap()), path).unwrap();
                    return ok("");
                }
                if cmd.after("-X") == Some("DELETE") {
                    assert_eq!(checked.get(), names.len() - 1);
                    assert_eq!(
                        cmd.last(),
                        "repos/GetBusbar/pulumi-busbar/releases/assets/101"
                    );
                    assert!(!deleted.replace(true));
                    return ok("");
                }
                if cmd.starts_with(&["gh", "release", "upload"]) {
                    assert!(deleted.get());
                    assert_eq!(cmd.last(), incomplete);
                    assert_eq!(cmd.after("--repo"), Some(GH_REPO));
                    assert!(!replaced.replace(true));
                    return ok("");
                }
                assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
                assert!(replaced.get());
                if cmd.after("--method") == Some("PATCH") {
                    assert_eq!(completed_state, "uploaded");
                    published.set(true);
                    return ok("");
                }
                ok(&provider_metadata(&names, true, true).replace(
                    r#""id":101,"state":"uploaded""#,
                    &format!(r#""id":200,"state":"{completed_state}""#),
                ))
            }),
        )
        .with_stage_dir(&f.root);
        let result = release.publish_provider("0.2.0", &directory);
        if draft && state == "starter" && completed_state == "uploaded" {
            result.unwrap();
            assert!(published.get());
        } else {
            let reported_state = if draft && state == "starter" {
                completed_state
            } else {
                state
            };
            refused(
                result,
                &format!("{incomplete} has incomplete state {reported_state:?}"),
            );
            assert!(!published.get());
        }
    }
}

#[test]
fn provider_publication_requires_matching_root_tag() {
    let f = Fixture::new();
    let (directory, _) = f.provider_assets();
    for (local, remote, head) in [("tag", "tag", "other"), ("tag", "moved", "tag")] {
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if cmd.starts_with(&["git", "remote", "get-url"]) {
                    return ok("git@github.com:GetBusbar/pulumi-busbar.git");
                }
                if cmd.starts_with(&["gh", "api", "--hostname", "github.com"]) {
                    assert_eq!(
                        cmd.args[4],
                        "repos/GetBusbar/pulumi-busbar/git/ref/tags/v0.2.0"
                    );
                    return ok(remote);
                }
                if cmd.is(&["git", "rev-parse", "refs/tags/v0.2.0"]) {
                    return ok(local);
                }
                if cmd.is(&["git", "rev-parse", "refs/tags/v0.2.0^{commit}"]) {
                    return ok("tag");
                }
                if cmd.is(&["git", "rev-parse", "HEAD"]) {
                    return ok(head);
                }
                panic!("unexpected call: {:?}", cmd.args);
            }),
        )
        .with_stage_dir(&f.root);
        refused(
            release.publish_provider("0.2.0", &directory),
            "root release tag",
        );
    }
}

#[test]
fn provider_publication_surfaces_release_lookup_failures() {
    let f = Fixture::new();
    let (directory, _) = f.provider_assets();
    let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            calls.borrow_mut().push(cmd.args.clone());
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return command_error(cmd, "HTTP 502: Bad Gateway\n");
            }
            ok("")
        }),
    )
    .with_stage_dir(&f.root);
    let result = release.publish_provider("0.2.0", &directory);
    assert!(matches!(result, Err(Error::Command { .. })), "{result:?}");
    drop(release);
    assert!(calls.into_inner().iter().all(|call| !(call.len() > 2
        && call[0] == "gh"
        && call[1] == "release"
        && call[2] != "view")));
}

#[test]
fn run_reports_command_errors() {
    let temporary = temp();
    let cmd = Cmd {
        args: ["git", "rev-parse", "refs/tags/missing"]
            .map(str::to_string)
            .to_vec(),
        cwd: temporary.path().to_path_buf(),
        stdout_file: None,
        env: Vec::new(),
        quiet: true,
    };
    match system().run(&cmd) {
        Err(Error::Command { stderr, code, .. }) => {
            assert!(!stderr.trim().is_empty());
            assert_ne!(code, Some(0));
        }
        other => panic!("expected a command error, got {other:?}"),
    }
}

#[test]
fn archives_require_the_release_tag_checkout() {
    let f = Fixture::new();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok(if cmd.args[2].contains("refs/tags") {
                    "tag"
                } else {
                    "other"
                });
            }
            panic!("built from the wrong checkout: {:?}", cmd.args);
        }),
    );
    refused(
        release.archives("0.2.0", &f.root.join("dist")),
        "root release tag",
    );
}

#[test]
fn sdk_publication_refuses_untracked_files() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.write(
        "sdk/nodejs/.npmrc",
        "//registry.npmjs.org/:_authToken=secret\n",
    );
    refused(release.publish_sdk("0.2.0"), "sdk/nodejs/.npmrc");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_refuses_staged_new_files() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.write("sdk/python/.env", "BUSBAR_ADMIN_TOKEN=secret\n");
    f.git(&["add", "-A"]);
    refused(release.publish_sdk("0.2.0"), "sdk/python/.env");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_refuses_renamed_or_deleted_files() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.git(&["config", "diff.renames", "true"]);
    for change in ["rename", "delete"] {
        let module = f.root.join("sdk/go.mod");
        let moved = f.root.join("sdk/go.mod.moved");
        if change == "rename" {
            fs::rename(&module, &moved).unwrap();
        } else {
            fs::remove_file(&module).unwrap();
        }
        refused(release.publish_sdk("0.2.0"), "sdk/go.mod");
        let _ = fs::remove_file(&moved);
        f.git(&["checkout", "-q", "--", "sdk/go.mod"]);
    }
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn missing_tool_is_a_refusal() {
    let temporary = temp();
    let mut runner = System {
        env: vec![("PATH".to_string(), temporary.path().display().to_string())],
        ..Default::default()
    };
    let cmd = Cmd {
        args: ["gh", "release", "view", "v0.2.0"]
            .map(str::to_string)
            .to_vec(),
        cwd: temporary.path().to_path_buf(),
        stdout_file: None,
        env: Vec::new(),
        quiet: false,
    };
    refused(runner.run(&cmd), "gh is not installed");
}

/// Real git, fake compiler; counts builds.
fn git_with_fake_builds(builds: &Cell<usize>) -> impl FnMut(&Cmd) -> Result<String, Error> + '_ {
    let mut real = system();
    move |cmd: &Cmd| {
        if cmd.starts_with(&["git"]) {
            return real.run(cmd);
        }
        builds.set(builds.get() + 1);
        fs::write(cmd.after("-o").unwrap(), "binary").unwrap();
        ok("")
    }
}

#[test]
fn archives_name_hidden_changes_and_allow_vendored_modules() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let builds = Cell::new(0);
    let mut release = Release::new(&f.root, git_with_fake_builds(&builds));
    f.write(
        ".git/info/exclude",
        "provider/vendor/\nprovider/zz_local.go\n",
    );
    f.write("provider/vendor/example.com/mod/mod.go", "package mod\n");
    release.archives("0.2.0", &f.root.join("dist")).unwrap();
    assert_eq!(builds.get(), 6);
    f.write("provider/zz_local.go", "package busbar\n");
    refused(
        release.archives("0.2.0", &f.root.join("dist")),
        "provider/zz_local.go",
    );
}

#[test]
fn archives_refuse_ignored_assembly_and_syso_files() {
    // go build assembles .s files and links .syso files, even with CGO_ENABLED=0.
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let builds = Cell::new(0);
    let mut release = Release::new(&f.root, git_with_fake_builds(&builds));
    f.write(".git/info/exclude", "*.s\n*.syso\n");
    for name in [
        "provider/zz_local.s",
        "provider/cmd/pulumi-resource-busbar/x_windows_amd64.syso",
    ] {
        f.write(name, "ignored");
        refused(release.archives("0.2.0", &f.root.join("dist")), name);
        assert_eq!(builds.get(), 0, "built with {name}");
        fs::remove_file(f.root.join(name)).unwrap();
    }
    // The -mod=readonly build never reads vendored modules.
    f.write("provider/vendor/example.com/mod/x.s", "ignored");
    release.archives("0.2.0", &f.root.join("dist")).unwrap();
    assert_eq!(builds.get(), 6);
}

#[test]
fn provider_publication_refuses_unexpected_assets() {
    let f = Fixture::new();
    let (directory, _) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(
                    &["debug.tar.gz".to_string()],
                    true,
                    false,
                ));
            }
            panic!("published a release with unexpected assets: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "debug.tar.gz",
    );
}

fn run_cli(f: &Fixture, args: &[&str]) -> (i32, String, String) {
    let mut release = f.release();
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli(&args, &mut release, &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn command_line_keeps_context_for_unexpected_errors() {
    let f = Fixture::new();
    f.init();
    f.write("sdk/python/pulumi_busbar/pulumi-plugin.json", "{");
    let (code, _, stderr) = run_cli(&f, &["prepare", "0.2.0"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("unexpected failure"), "{stderr}");
    assert!(
        stderr.contains("sdk/python/pulumi_busbar/pulumi-plugin.json"),
        "{stderr}"
    );
    assert!(stderr.contains("invalid JSON"), "{stderr}");
}

#[test]
fn sdk_publication_requires_the_go_version_stamp() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.write(
        "sdk/go/busbar/internal/pulumiVersion.go",
        "var SdkVersion semver.Version = semver.Version{}\n",
    );
    refused(release.publish_sdk("0.2.0"), "prepare");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_requires_the_published_root_tag() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.git(&["push", "-q", "origin", ":refs/tags/v0.2.0"]);
    refused(release.publish_sdk("0.2.0"), "missing remote root tag");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_checks_and_uses_the_push_url() {
    let f = Fixture::new();
    f.init();
    let mirror = f.temporary.path().join("mirror.git");
    let mirror = mirror.to_str().unwrap();
    git(f.temporary.path(), &["init", "--bare", "-q", mirror]);
    f.git(&["remote", "set-url", "--push", "origin", mirror]);
    let other = f.temporary.path().join("other.git");
    let other = other.to_str().unwrap();
    git(f.temporary.path(), &["init", "--bare", "-q", other]);
    f.git(&["config", "remote.sdk-tool-publish-0.url", other]);
    f.git(&["config", "remote.sdk-tool-publish-0.pushurl", other]);
    f.git(&["config", &format!("url.{other}.pushInsteadOf"), mirror]);

    let mut runner = system();
    let mut release = Release::new(
        &f.root,
        mock(|cmd| {
            for arg in &cmd.args {
                assert!(
                    !arg.starts_with("remote.")
                        || !(arg.ends_with(".url=") || arg.ends_with(".pushurl=")),
                    "empty remote URL reset in {arg}"
                );
            }
            runner.run(cmd)
        }),
    );
    release.prepare("0.2.0").unwrap();
    // Fetch and push name different repositories: the provider release would diverge.
    let original_fetch = f.git(&["remote", "get-url", "origin"]);
    refused(
        release.publish_sdk("0.2.0"),
        "origin fetch and push URLs name different repositories",
    );
    f.git(&["remote", "set-url", "origin", mirror]);
    refused(release.publish_sdk("0.2.0"), "missing remote root tag");

    f.git(&["push", "-q", "origin", "refs/tags/v0.2.0"]);
    let published = release.publish_sdk("0.2.0").unwrap();
    assert!(f
        .git(&["ls-remote", mirror, "refs/tags/sdk/v0.2.0"])
        .starts_with(&published));
    for elsewhere in [original_fetch.as_str(), other] {
        assert!(f
            .git(&["ls-remote", elsewhere, "refs/tags/sdk/v0.2.0"])
            .is_empty());
    }
}

#[test]
fn provider_publication_refuses_divergent_origin_fetch_and_push() {
    let f = Fixture::new();
    let (directory, _) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "remote", "get-url"]) {
                return ok(if cmd.args.iter().any(|arg| arg == "--push") {
                    "git@github.com:Fork/pulumi-busbar.git"
                } else {
                    "https://github.com/GetBusbar/pulumi-busbar.git"
                });
            }
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok("source");
            }
            panic!("unexpected call: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "origin fetch and push URLs name different repositories",
    );
}

#[test]
fn sdk_publication_requires_remote_root_tag_to_match_local() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    // Move the remote root tag to a different commit.
    f.git(&["commit", "-q", "--allow-empty", "-m", "elsewhere"]);
    let moved = f.git(&["rev-parse", "HEAD"]);
    f.git(&[
        "push",
        "-q",
        "--force",
        "origin",
        &format!("{moved}:refs/tags/v0.2.0"),
    ]);
    f.git(&["reset", "-q", "--hard", "v0.2.0"]);
    release.prepare("0.2.0").unwrap();
    refused(
        release.publish_sdk("0.2.0"),
        "remote v0.2.0 is not the local root release tag",
    );
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_rejects_a_second_instead_of_rewrite() {
    let f = Fixture::new();
    f.init();
    let origin = f.git(&["remote", "get-url", "origin"]);
    let resolved = f.temporary.path().join("resolved.git");
    let resolved = resolved.to_str().unwrap();
    let other = f.temporary.path().join("other.git");
    let other = other.to_str().unwrap();
    git(f.temporary.path(), &["init", "--bare", "-q", other]);
    f.git(&["config", &format!("url.{resolved}.insteadOf"), &origin]);
    f.git(&["config", &format!("url.{other}.insteadOf"), resolved]);

    refused(
        f.release().publish_sdk("0.2.0"),
        "Git URL rewrites alter the resolved release destination",
    );
}

#[test]
fn sdk_publication_redacts_credentials_from_failed_remote_lookup() {
    let f = Fixture::new();
    let url = "https://bot:placeholder-secret@github.com/GetBusbar/pulumi-busbar.git";
    let mut release = Release::new(
        &f.root,
        mock(|cmd| {
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok("source");
            }
            if cmd.is(&["git", "config", "--name-only", "--list"]) {
                return ok("");
            }
            if cmd.starts_with(&["git", "remote", "get-url"])
                || cmd.args.iter().any(|arg| arg == "--get-url")
            {
                return ok(url);
            }
            assert!(cmd.is(&["git", "ls-remote", "--refs", "--", url, "refs/tags/v0.2.0"]));
            command_error(
                cmd,
                &format!("fatal: '{url}' redirected to \"ssh://another-user@example.test/repo\""),
            )
        }),
    );
    let error = release.publish_sdk("0.2.0").unwrap_err().to_string();
    assert!(!error.contains("placeholder-secret"));
    assert!(!error.contains("another-user"));
    assert_eq!(
        error
            .matches("https://REDACTED@github.com/GetBusbar/pulumi-busbar.git")
            .count(),
        2
    );
    assert!(error.contains("ssh://REDACTED@example.test/repo"));
    assert!(error.contains("exited with status 1"));
}

#[test]
fn failed_remote_lookup_keeps_quoted_credentials_out_of_diagnostics() {
    let temporary = temp();
    let git = temporary.path().join("git");
    write(
        &git,
        r#"#!/bin/sh
case "$1" in
    rev-parse) printf '%s\n' source ;;
    remote) printf '%s\n' "$TEST_REMOTE" ;;
    config) ;;
    -c) printf '%s\n' "$TEST_REMOTE" ;;
    ls-remote)
        if [ "$2" = --get-url ]; then
            printf '%s\n' "$TEST_REMOTE"
        else
            [ "$2" = --refs ] && [ "$3" = -- ] && [ "$4" = "$TEST_REMOTE" ] || exit 99
            printf "fatal: '%s'\n" "$4" >&2
            printf 'remote.origin.pushurl=%s\nuserinfo=%s\n' "$4" "$TEST_USERINFO" >&2
            exit 42
        fi ;;
    *) exit 99 ;;
esac
"#,
    );
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();

    for password in ["placeholder'secret", r#"placeholder"secret"#] {
        let userinfo = format!("bot:{password}");
        let remote = format!("https://{userinfo}@example.test/repo.git");
        let env = vec![
            ("PATH".to_string(), temporary.path().display().to_string()),
            ("TEST_REMOTE".to_string(), remote.clone()),
            ("TEST_USERINFO".to_string(), userinfo.clone()),
        ];
        let output = Command::new(env!("CARGO_BIN_EXE_sdk-tool"))
            .args(["release", "publish-sdk", "0.2.0"])
            .envs(env.iter().cloned())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("fatal: 'https://REDACTED@example.test/repo.git'"));
        assert!(stderr.contains("remote.origin.pushurl=https://REDACTED@example.test/repo.git"));
        assert!(stderr.contains("userinfo=REDACTED"));
        assert!(stderr.contains("exited with status 42"));

        let cmd = Cmd {
            args: [
                "git",
                "ls-remote",
                "--refs",
                "--",
                &remote,
                "refs/tags/v0.2.0",
            ]
            .map(str::to_string)
            .to_vec(),
            cwd: temporary.path().to_path_buf(),
            stdout_file: None,
            env,
            quiet: true,
        };
        let error = system().run(&cmd).unwrap_err();
        let displayed = error.to_string();
        let Error::Command {
            args,
            code: Some(42),
            stderr: captured,
        } = error
        else {
            panic!("expected failed remote lookup");
        };
        assert_eq!(args[4], "https://REDACTED@example.test/repo.git");
        assert!(captured.contains("userinfo=REDACTED"));
        for diagnostic in [&*stderr, &displayed, &captured] {
            assert!(!diagnostic.contains(password));
            assert!(!diagnostic.contains(&userinfo));
            assert!(!diagnostic.contains(&remote));
        }
    }
}

#[test]
fn sdk_publication_ignores_branches_named_like_tags() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    // Delete the tag first: once the lookalike branch exists, git rejects
    // refs/tags/v0.2.0 as an ambiguous push destination.
    f.git(&["push", "-q", "origin", ":refs/tags/v0.2.0"]);
    f.git(&["push", "-q", "origin", "HEAD:refs/heads/refs/tags/v0.2.0"]);
    refused(release.publish_sdk("0.2.0"), "missing remote root tag");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn sdk_publication_requires_every_prepared_version() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    for relative in [
        "sdk/nodejs/package.json",
        "sdk/python/pulumi_busbar/pulumi-plugin.json",
        "sdk/go/busbar/pulumi-plugin.json",
    ] {
        let stamped = f.read(relative);
        let mut manifest = json::parse(&stamped).unwrap();
        manifest.set("version", Value::str("0.1.0")).unwrap();
        f.write(relative, &json::to_string_indent(&manifest, 2));
        refused(release.publish_sdk("0.2.0"), "prepare");
        f.write(relative, &stamped);
    }
    // A stale nested pulumi.version in sdk/nodejs/package.json must also be rejected.
    let node_stamped = f.read("sdk/nodejs/package.json");
    let mut node_manifest = json::parse(&node_stamped).unwrap();
    node_manifest
        .get_mut("pulumi")
        .unwrap()
        .set("version", Value::str("0.1.0"))
        .unwrap();
    f.write(
        "sdk/nodejs/package.json",
        &json::to_string_indent(&node_manifest, 4),
    );
    refused(release.publish_sdk("0.2.0"), "prepare");
    f.write("sdk/nodejs/package.json", &node_stamped);
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn missing_tag_error_keeps_git_detail() {
    let f = Fixture::new();
    f.init();
    match f.release().prepare("0.4.0") {
        Err(Error::Refusal(message)) => {
            let detail = message
                .strip_prefix("missing root release tag v0.4.0: ")
                .unwrap_or_else(|| panic!("{message}"));
            assert!(
                !detail.is_empty() && !detail.starts_with("git exited"),
                "{message}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn sdk_publication_requires_prepared_versions() {
    let f = Fixture::new();
    f.init();
    refused(f.release().publish_sdk("0.2.0"), "prepare");
    assert_eq!(f.sdk_tag(), "");
}

#[test]
fn prepare_validates_before_writing() {
    let f = Fixture::new();
    f.init();
    f.git(&["tag", "v0.3.0"]);
    let before = f.stamped_files();
    let mut release = f.release();
    refused(release.prepare("0.3.0"), "Python SDK");
    assert_eq!(f.stamped_files(), before);
    f.write("sdk/python/setup.py", "VERSION = \"0.3.0\"\n");
    f.write("sdk/go/busbar/pulumi-plugin.json", "{");
    assert!(matches!(release.prepare("0.3.0"), Err(Error::Failure(_))));
    let mut expected = before.clone();
    expected.insert(
        "sdk/go/busbar/pulumi-plugin.json".to_string(),
        "{".to_string(),
    );
    assert_eq!(f.stamped_files(), expected);
    f.write(
        "sdk/go/busbar/pulumi-plugin.json",
        &before["sdk/go/busbar/pulumi-plugin.json"],
    );
    f.write(
        "sdk/go/busbar/internal/pulumiVersion.go",
        "package internal\n",
    );
    refused(release.prepare("0.3.0"), "Go SDK");
    let mut expected = before.clone();
    expected.insert(
        "sdk/go/busbar/internal/pulumiVersion.go".to_string(),
        "package internal\n".to_string(),
    );
    assert_eq!(f.stamped_files(), expected);
}

#[test]
fn prepare_requires_the_release_tag_checkout() {
    let f = Fixture::new();
    f.init();
    f.git(&["commit", "--allow-empty", "-qm", "after release"]);
    let before = f.stamped_files();
    let mut release = f.release();
    refused(release.prepare("0.2.0"), "root release tag");
    refused(release.prepare("0.4.0"), "root release tag");
    assert_eq!(f.stamped_files(), before);
}

#[test]
fn archives_reject_uncommitted_provider_sources() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let builds = Cell::new(0);
    let mut release = Release::new(&f.root, git_with_fake_builds(&builds));
    f.write(
        "provider/cmd/pulumi-resource-busbar/schema-embed.json",
        r#"{"name":"busbar","provider":{},"resources":{"busbar:index/config:Config":{},"busbar:index/hook:Hook":{},"busbar:index/virtualKey:VirtualKey":{},"regenerated":{}},"functions":{"busbar:index/getInfo:getInfo":{}}}"#,
    );
    release.archives("0.2.0", &f.root.join("dist")).unwrap();
    assert_eq!(builds.get(), 6);
    for edit in [
        "provider/resources.go",
        "provider/extra.go",
        "LICENSE",
        "provider/cmd/pulumi-resource-busbar/bridge-metadata.json",
    ] {
        f.write(edit, "changed");
        refused(
            release.archives("0.2.0", &f.root.join("dist")),
            "differ from the root tag",
        );
        f.git(&["checkout", "-q", "--", "."]);
        f.git(&["clean", "-qfd", "provider"]);
    }
    assert_eq!(builds.get(), 6);
}

#[test]
fn failed_archives_rerun_preserves_the_previous_set() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let before: Vec<_> = names
        .iter()
        .map(|name| fs::read(directory.join(name)).unwrap())
        .collect();
    f.write("LICENSE", "license");
    f.write(
        "provider/cmd/pulumi-resource-busbar/schema-embed.json",
        VALID_SCHEMA,
    );
    let builds = Cell::new(0);
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "status"]) || cmd.starts_with(&["git", "ls-files"]) {
                return ok("");
            }
            if cmd.starts_with(&["git"]) {
                return ok("source");
            }
            builds.set(builds.get() + 1);
            if builds.get() == 3 {
                return command_error(cmd, "");
            }
            fs::write(cmd.after("-o").unwrap(), "binary").unwrap();
            ok("")
        }),
    );
    let result = release.archives("0.2.0", &directory);
    assert!(matches!(result, Err(Error::Command { .. })), "{result:?}");
    let after: Vec<_> = names
        .iter()
        .map(|name| fs::read(directory.join(name)).unwrap())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn provider_publication_rechecks_existing_draft_inventory_by_id() {
    // An extra asset, or the pre-existing uploaded asset re-uploaded under a new ID.
    for change in ["none", "extra", "replaced"] {
        let unexpected = change != "none";
        let f = Fixture::new();
        let (directory, names) = f.provider_assets();
        let uploads = Cell::new(0);
        let published = Cell::new(false);
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if let Some(answer) = tagged(cmd) {
                    return answer;
                }
                if cmd.starts_with(&["gh", "release", "view"]) {
                    return ok(&provider_metadata(&names[..1], true, false));
                }
                if let Some(path) = &cmd.stdout_file {
                    fs::copy(directory.join(path.file_name().unwrap()), path).unwrap();
                    return ok("");
                }
                if cmd.starts_with(&["gh", "release", "upload"]) {
                    uploads.set(uploads.get() + 1);
                    return ok("");
                }
                assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
                assert_eq!(uploads.get(), 6);
                if cmd.after("--method") == Some("PATCH") {
                    published.set(true);
                    return ok("");
                }
                let mut inventory = names.clone();
                if change == "extra" {
                    inventory.push("extra.tar.gz".to_string());
                }
                let metadata = provider_metadata(&inventory, true, true);
                if change == "replaced" {
                    return ok(&metadata.replace(r#""id":100,"#, r#""id":900,"#));
                }
                ok(&metadata)
            }),
        )
        .with_stage_dir(&f.root);
        let result = release.publish_provider("0.2.0", &directory);
        if unexpected {
            refused(result, "asset inventory changed");
        } else {
            result.unwrap();
        }
        assert_eq!(published.get(), !unexpected);
    }
}

#[test]
fn archives_reject_hidden_provider_changes() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let mut real = system();
    let mut release = Release::new(
        &f.root,
        mock(move |cmd: &Cmd| {
            if cmd.starts_with(&["git"]) {
                return real.run(cmd);
            }
            panic!("built hidden changes: {:?}", cmd.args);
        }),
    );
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        f.git(&["update-index", flag, "provider/resources.go"]);
        f.write("provider/resources.go", "package busbar\n// local\n");
        refused(
            release.archives("0.2.0", &f.root.join("dist")),
            "differ from the root tag",
        );
        f.git(&[
            "update-index",
            &flag.replace("--", "--no-"),
            "provider/resources.go",
        ]);
        f.git(&["checkout", "-q", "--", "provider/resources.go"]);
    }
    f.write(".git/info/exclude", "provider/zz_local.go\n");
    f.write("provider/zz_local.go", "package busbar\n");
    refused(
        release.archives("0.2.0", &f.root.join("dist")),
        "differ from the root tag",
    );
}

#[test]
fn release_cli_preserves_non_utf8_paths_and_rejects_non_utf8_text() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let f = Fixture::new();
    let (directory, _) = f.provider_assets();
    let non_utf8 = f.root.join(OsString::from_vec(b"dest-\xff".to_vec()));
    // Some filesystems reject non-UTF-8 names even though the CLI accepts them.
    let path_exists = match fs::rename(directory, &non_utf8) {
        Ok(()) => true,
        Err(error)
            if error.kind() == std::io::ErrorKind::InvalidInput
                || (cfg!(target_os = "macos") && error.raw_os_error() == Some(92)) =>
        {
            false
        }
        Err(error) => panic!("{error}"),
    };
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| tagged(cmd).unwrap_or_else(|| command_error(cmd, "reached GitHub"))),
    )
    .with_stage_dir(&f.root);
    let mut inline_destination = OsString::from("--destination=");
    inline_destination.push(&non_utf8);
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        cli(
            &[
                "publish-provider".into(),
                "0.2.0".into(),
                inline_destination
            ],
            &mut release,
            &mut out,
            &mut err,
        ),
        1
    );
    let expected = if path_exists {
        "exited with status"
    } else {
        "missing release asset"
    };
    assert!(String::from_utf8_lossy(&err).contains(expected));
    err.clear();
    assert_eq!(
        cli(
            &["validate".into(), OsString::from_vec(vec![0xff])],
            &mut release,
            &mut out,
            &mut err,
        ),
        2
    );
    assert!(String::from_utf8_lossy(&err).contains("must be valid UTF-8"));
}

#[test]
fn command_line_reports_refusals_plainly() {
    let f = Fixture::new();
    f.init();
    for (arguments, message) in [
        (["prepare", "v1.2.3"], "stable v0/v1 version"),
        (["prepare", "1.2.3"], "missing root release tag v1.2.3"),
    ] {
        let (code, _, stderr) = run_cli(&f, &arguments);
        assert_ne!(code, 0);
        assert!(stderr.contains(message), "{stderr}");
        assert!(!stderr.contains("unexpected failure"), "{stderr}");
    }
}

#[test]
fn provider_publication_rejects_unverified_archives() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            panic!("published unverified assets: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    let sums_path = directory.join("SHA256SUMS");
    let archive = directory.join(&names[0]);
    let original_archive = fs::read(&archive).unwrap();
    for corrupt in ["archive", "listing"] {
        let sums = read(&sums_path);
        if corrupt == "archive" {
            fs::write(&archive, "truncated").unwrap();
        } else {
            fs::write(&sums_path, sums.split_once('\n').unwrap().1).unwrap();
        }
        refused(release.publish_provider("0.2.0", &directory), "SHA256SUMS");
        fs::write(&sums_path, &sums).unwrap();
        fs::write(&archive, &original_archive).unwrap();
    }
}

#[test]
fn rejects_unsupported_versions_and_stale_python_sdk() {
    for version in [
        "2.0.0",
        "01.0.0",
        "0.2.0-rc.1",
        "0.2.0; echo bad",
        "0.2",
        "0.02.0",
        "0.18446744073709551616.0",
        "1.0.18446744073709551616",
        "1.18446744073709551615.0",
        "0.9007199254740992.0",
        "1.0.9007199254740992",
        "0.0.0",
        "",
    ] {
        assert!(
            matches!(validate_version(version), Err(Error::Refusal(_))),
            "{version}"
        );
    }
    for version in [
        "0.0.1",
        "0.2.0",
        "1.0.0",
        "0.10.21",
        "1.9007199254740991.0",
        "0.0.9007199254740991",
    ] {
        assert!(validate_version(version).is_ok(), "{version}");
    }
    let f = Fixture::new();
    f.init();
    f.git(&["tag", "v0.3.0"]);
    refused(f.release().prepare("0.3.0"), "Python SDK");
}

#[test]
fn only_release_programs_run() {
    let temporary = temp();
    for program in ["sh", "/usr/bin/git", "./git", ""] {
        let cmd = Cmd {
            args: vec![program.to_string(), "-c".to_string(), "true".to_string()],
            cwd: temporary.path().to_path_buf(),
            stdout_file: None,
            env: Vec::new(),
            quiet: true,
        };
        refused(system().run(&cmd), "is not a program sdk-tool runs");
    }
}

#[cfg(unix)]
#[test]
fn provider_publication_uses_explicit_stage_dir_and_surfaces_lookup_stderr() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let explicit_stage = temp();
    let stage_alias = f.root.join("stage-alias");
    let expected_root = fs::canonicalize(explicit_stage.path()).unwrap();
    std::os::unix::fs::symlink(&expected_root, &stage_alias).unwrap();
    let upload_cwds = RefCell::new(Vec::new());
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "remote", "get-url"]) {
                return ok("https://github.com/GetBusbar/pulumi-busbar.git");
            }
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok("source");
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&names[..0], true, false));
            }
            if cmd.starts_with(&["gh", "release", "upload"]) {
                upload_cwds
                    .borrow_mut()
                    .push(fs::canonicalize(&cmd.cwd).unwrap());
                return ok("");
            }
            if cmd.starts_with(&["gh", "release", "edit"]) {
                return ok("");
            }
            if cmd.starts_with(&["gh", "api"]) && cmd.args[4].contains("/releases/assets/") {
                if let Some(path) = &cmd.stdout_file {
                    fs::copy(directory.join(path.file_name().unwrap()), path).unwrap();
                }
                return ok("");
            }
            if cmd.starts_with(&["gh", "api"]) && cmd.args[4].ends_with("/releases/42") {
                return ok(&provider_metadata(&names, true, true));
            }
            ok("source")
        }),
    )
    .with_stage_dir(&stage_alias);
    release.publish_provider("0.2.0", &directory).unwrap();
    let cwds = upload_cwds.borrow();
    assert_eq!(cwds.len(), names.len());
    assert!(cwds.iter().all(|cwd| cwd.starts_with(&expected_root)));

    // Quiet lookup failures other than "release not found" must include stderr in Display.
    let mut failing = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.starts_with(&["git", "remote", "get-url"]) {
                return ok("https://github.com/GetBusbar/pulumi-busbar.git");
            }
            if cmd.starts_with(&["git", "rev-parse"]) {
                return ok("source");
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return command_error(cmd, "HTTP 403: Resource not accessible by integration");
            }
            ok("source")
        }),
    )
    .with_stage_dir(&f.root);
    let err = failing.publish_provider("0.2.0", &directory).unwrap_err();
    assert!(
        err.to_string()
            .contains("HTTP 403: Resource not accessible"),
        "quiet lookup error dropped stderr: {err}"
    );
}

#[test]
fn provider_publication_retries_after_partial_sibling_stage() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let sibling_root = fs::canonicalize(directory.parent().unwrap()).unwrap();
    let fallback_root = fs::canonicalize(std::env::temp_dir()).unwrap();
    let failed_stage = RefCell::new(None::<PathBuf>);
    let uploads = Cell::new(0);
    let published = Cell::new(false);
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&[], true, false));
            }
            if cmd.starts_with(&["gh", "release", "upload"]) {
                let cwd = fs::canonicalize(&cmd.cwd).unwrap();
                assert_eq!(cwd.parent(), Some(fallback_root.as_path()));
                let failed_stage = failed_stage.borrow();
                let failed_stage = failed_stage
                    .as_ref()
                    .expect("sibling staging was attempted");
                assert!(!failed_stage.exists());
                let name = &names[uploads.get()];
                assert_eq!(cmd.last(), name);
                assert_eq!(
                    fs::read(cmd.cwd.join(name)).unwrap(),
                    fs::read(directory.join(name)).unwrap()
                );
                uploads.set(uploads.get() + 1);
                return ok("");
            }
            if let Some(path) = &cmd.stdout_file {
                fs::copy(directory.join(path.file_name().unwrap()), path).unwrap();
                return ok("");
            }
            assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
            if cmd.after("--method") == Some("PATCH") {
                assert_eq!(cmd.after("-F"), Some("draft=false"));
                assert_eq!(cmd.after("-f"), Some("make_latest=legacy"));
                published.set(true);
                return ok("");
            }
            ok(&provider_metadata(&names, true, true))
        }),
    );
    release
        .publish_provider_with_snapshot("0.2.0", &directory, None, None, |source, snapshot| {
            let stage = snapshot.parent().unwrap();
            if source.ends_with(&names[1])
                && fs::canonicalize(stage.parent().unwrap())? == sibling_root
            {
                assert!(stage.join(&names[0]).is_file());
                fs::write(snapshot, b"partial snapshot")?;
                failed_stage.replace(Some(stage.to_path_buf()));
                return Err(std::io::Error::other("injected sibling snapshot failure"));
            }
            fs::copy(source, snapshot)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(uploads.get(), names.len());
    assert!(published.get());
}

#[test]
fn provider_retry_downloads_into_selected_stage_dir() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let explicit_stage = temp();
    let expected_root = fs::canonicalize(explicit_stage.path()).unwrap();
    let download_paths = RefCell::new(Vec::new());
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&names[..2], true, false));
            }
            if cmd.starts_with(&["gh", "api"]) && cmd.args[4].contains("/releases/assets/") {
                let target = cmd
                    .stdout_file
                    .as_ref()
                    .expect("asset download must stream to a file");
                let parent = fs::canonicalize(target.parent().unwrap()).unwrap();
                assert!(
                    parent.starts_with(&expected_root),
                    "download landed outside selected stage dir: {}",
                    parent.display()
                );
                let name = target.file_name().unwrap().to_str().unwrap();
                fs::write(target, fs::read(directory.join(name)).unwrap()).unwrap();
                download_paths.borrow_mut().push(target.clone());
                return ok("");
            }
            if cmd.starts_with(&["gh", "release", "upload"]) {
                return ok("");
            }
            assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
            if cmd.after("--method") == Some("PATCH") {
                return ok("");
            }
            ok(&provider_metadata(&names, true, true))
        }),
    )
    .with_stage_dir(explicit_stage.path());
    release.publish_provider("0.2.0", &directory).unwrap();
    let downloaded = download_paths.borrow();
    assert_eq!(downloaded.len(), names.len());
    assert!(downloaded.iter().all(|path| !path.exists()));
}

#[test]
fn command_line_rejects_invalid_destination_and_github_repo_flags() {
    let f = Fixture::new();
    f.init();
    for (arguments, expected_snippet) in [
        (
            &["validate", "0.2.0", "--destination", "--bogus"][..],
            "expected a directory path",
        ),
        (
            &["validate", "0.2.0", "--destination", "dist"][..],
            "--destination requires archives or publish-provider",
        ),
        (
            &["publish-sdk", "0.2.0", "--destination=dist"][..],
            "--destination requires archives or publish-provider",
        ),
        (
            &["publish-provider", "0.2.0", "--destination", "--bogus"][..],
            "expected a directory path",
        ),
        (
            &["publish-provider", "0.2.0", "--github-repo", "--bogus"][..],
            "--github-repo requires OWNER/REPO",
        ),
    ] {
        let (code, stdout, stderr) = run_cli(&f, arguments);
        assert_eq!(code, 2, "{arguments:?}: {stderr}");
        assert!(stdout.is_empty(), "{arguments:?}: {stdout}");
        assert!(stderr.contains(expected_snippet), "{arguments:?}: {stderr}");
    }

    // Inline --destination=... continues to accept directory names starting with '-'.
    let (code, stdout, stderr) = run_cli(&f, &["publish-provider", "0.2.0", "--destination=-dash"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty());
    assert!(stderr.contains("missing release asset"), "{stderr}");
}

#[test]
fn provider_publication_rejects_non_archive_files_with_matching_checksums() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    fs::write(directory.join(&names[0]), b"not a gzip tar archive").unwrap();
    let sums: String = names[..names.len() - 1]
        .iter()
        .map(|name| checksum_line(&directory.join(name)).unwrap())
        .collect();
    fs::write(directory.join("SHA256SUMS"), sums).unwrap();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            panic!(
                "touched GitHub or git before rejecting non-archive asset: {:?}",
                cmd.args
            );
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "invalid provider archive",
    );
}

#[test]
fn provider_publication_isolates_staged_assets_from_in_place_source_writes() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let original_bytes = fs::read(directory.join(&names[0])).unwrap();
    let original_digest = sha256::hex_digest(&original_bytes);
    let mutated = Cell::new(false);
    let uploaded_first = RefCell::new(Vec::<u8>::new());
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                // Overwrite the source archive IN PLACE (same inode) after staging/preflight.
                if !mutated.replace(true) {
                    use std::io::Write as _;
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(directory.join(&names[0]))
                        .unwrap();
                    file.write_all(b"mutated in place after preflight").unwrap();
                }
                return ok(&provider_metadata(&[], true, false));
            }
            if cmd.starts_with(&["gh", "release", "upload"]) {
                let name = cmd.last();
                let bytes = fs::read(cmd.cwd.join(name)).unwrap();
                if name == names[0] {
                    *uploaded_first.borrow_mut() = bytes;
                }
                return ok("");
            }
            if let Some(path) = &cmd.stdout_file {
                let name = path.file_name().unwrap().to_str().unwrap();
                if name == names[0] {
                    fs::write(path, uploaded_first.borrow().as_slice()).unwrap();
                } else {
                    fs::copy(directory.join(name), path).unwrap();
                }
                return ok("");
            }
            assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
            if cmd.after("--method") == Some("PATCH") {
                return ok("");
            }
            ok(&provider_metadata(&names, true, true))
        }),
    )
    .with_stage_dir(&f.root);
    release.publish_provider("0.2.0", &directory).unwrap();
    assert!(mutated.get());
    assert_eq!(
        sha256::hex_digest(&uploaded_first.borrow()),
        original_digest
    );
}

#[test]
fn provider_publication_refuses_draft_finalization_when_uploaded_asset_is_replaced() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let published = Cell::new(false);
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&[], true, false));
            }
            if cmd.starts_with(&["gh", "release", "upload"]) {
                return ok("");
            }
            if let Some(path) = &cmd.stdout_file {
                let name = path.file_name().unwrap().to_str().unwrap();
                if name == names[2] {
                    fs::write(path, b"tampered replacement asset bytes").unwrap();
                } else {
                    fs::copy(directory.join(name), path).unwrap();
                }
                return ok("");
            }
            assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
            if cmd.after("--method") == Some("PATCH") {
                published.set(true);
                return ok("");
            }
            ok(&provider_metadata(&names, true, true).replace(r#""id":102"#, r#""id":999"#))
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        "changed before finalization",
    );
    assert!(!published.get());
}

#[test]
fn archives_reject_invalid_embedded_provider_schema() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let (directory, names) = f.provider_assets();
    let before: Vec<_> = names
        .iter()
        .map(|name| fs::read(directory.join(name)).unwrap())
        .collect();
    let builds = Cell::new(0);
    let mut release = Release::new(&f.root, git_with_fake_builds(&builds));
    for broken in [
        "{not valid json",
        "{}",
        r#"{"name":"other","resources":{}}"#,
        r#"{"name":"busbar","provider":{},"resources":{},"functions":{}}"#,
        VALID_SCHEMA
            .replace(r#""busbar:index/hook:Hook":{},"#, "")
            .as_str(),
        VALID_SCHEMA
            .replace(r#","functions":{"busbar:index/getInfo:getInfo":{}}"#, "")
            .as_str(),
        VALID_SCHEMA.replace(r#""provider":{},"#, "").as_str(),
    ] {
        f.write(
            "provider/cmd/pulumi-resource-busbar/schema-embed.json",
            broken,
        );
        refused(
            release.archives("0.2.0", &directory),
            "invalid embedded provider schema",
        );
    }
    assert_eq!(builds.get(), 0);
    let after: Vec<_> = names
        .iter()
        .map(|name| fs::read(directory.join(name)).unwrap())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn sdk_publication_refuses_stale_python_setup_version() {
    let f = Fixture::new();
    f.init();
    let mut release = f.release();
    release.prepare("0.2.0").unwrap();
    f.write("sdk/python/setup.py", "VERSION = \"0.1.0\"\n");
    refused(release.publish_sdk("0.2.0"), "prepare");
    assert!(f.sdk_tag().is_empty());
}

#[test]
fn sdk_publication_supports_explicit_github_repo_from_gitlab_checkout() {
    let f = Fixture::new();
    f.init();
    f.release().prepare("0.2.0").unwrap();
    let expected_remote = "https://github.com/GetBusbar/pulumi-busbar.git";
    let pushed_to = RefCell::new(String::new());
    let mut real = system();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if cmd.args.iter().any(|arg| arg == expected_remote)
                || cmd
                    .args
                    .iter()
                    .any(|arg| arg.contains(&format!("={expected_remote}")))
            {
                if cmd.args.iter().any(|arg| arg == "ls-remote") {
                    if cmd.args.iter().any(|arg| arg == "--get-url") {
                        return ok(expected_remote);
                    }
                    let target = cmd.last();
                    if target == "refs/tags/v0.2.0" {
                        let sha = f.git(&["rev-parse", "refs/tags/v0.2.0"]);
                        return ok(&format!("{sha}\trefs/tags/v0.2.0"));
                    }
                    return ok("");
                }
                if cmd.args.iter().any(|arg| arg == "push") {
                    *pushed_to.borrow_mut() = expected_remote.to_string();
                    return ok("");
                }
            }
            real.run(cmd)
        }),
    );
    // origin still points to the local fixture remote (simulating GitLab), while
    // --github-repo directs publish-sdk to GitHub.
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli(
        &[
            "publish-sdk",
            "0.2.0",
            "--github-repo",
            "GetBusbar/pulumi-busbar",
        ],
        &mut release,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert_eq!(pushed_to.borrow().as_str(), expected_remote);
    assert!(f.sdk_tag().is_empty());
}

#[test]
fn archives_reject_mid_build_source_and_head_changes() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let (directory, names) = f.provider_assets();
    let before: Vec<_> = names
        .iter()
        .map(|name| fs::read(directory.join(name)).unwrap())
        .collect();
    for kind in ["source", "head", "schema"] {
        let builds = Cell::new(0);
        let mut real = system();
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if cmd.starts_with(&["git"]) {
                    return real.run(cmd);
                }
                builds.set(builds.get() + 1);
                if builds.get() == 3 {
                    if kind == "source" {
                        f.write(
                            "provider/resources.go",
                            "package busbar\n// edited mid-build\n",
                        );
                    } else if kind == "head" {
                        f.git(&["commit", "--allow-empty", "-qm", "moved head"]);
                    } else {
                        f.write(
                            "provider/cmd/pulumi-resource-busbar/schema-embed.json",
                            r#"{"name":"busbar","provider":{},"resources":{"busbar:index/config:Config":{},"busbar:index/hook:Hook":{},"busbar:index/virtualKey:VirtualKey":{},"busbar:index:Changed":{}},"functions":{"busbar:index/getInfo:getInfo":{}}}"#,
                        );
                    }
                }
                fs::write(cmd.after("-o").unwrap(), "binary").unwrap();
                ok("")
            }),
        );
        let needle = if kind == "source" {
            "differ from the root tag"
        } else if kind == "head" {
            "root release tag"
        } else {
            "changed during archive build"
        };
        refused(release.archives("0.2.0", &directory), needle);
        let after: Vec<_> = names
            .iter()
            .map(|name| fs::read(directory.join(name)).unwrap())
            .collect();
        assert_eq!(before, after, "archives modified on {kind} change");
        f.git(&[
            "checkout",
            "-q",
            "refs/tags/v0.2.0",
            "--",
            "provider/resources.go",
        ]);
        f.write(
            "provider/cmd/pulumi-resource-busbar/schema-embed.json",
            VALID_SCHEMA,
        );
        f.git(&["reset", "-q", "--hard", "refs/tags/v0.2.0"]);
    }
}

#[test]
fn provider_publication_reports_both_stage_errors_when_fallback_fails() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            panic!(
                "reached external tool after staging failure: {:?}",
                cmd.args
            )
        }),
    );
    let sibling_root = fs::canonicalize(directory.parent().unwrap()).unwrap();
    let err = release
        .publish_provider_with_snapshot("0.2.0", &directory, None, None, |_source, snapshot| {
            let parent = snapshot.parent().unwrap().parent().unwrap();
            if fs::canonicalize(parent)? == sibling_root {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "primary parent unwritable",
                ))
            } else {
                Err(std::io::Error::other("fallback disk full"))
            }
        })
        .unwrap_err()
        .to_string();
    let expected_source = directory.join(&names[0]);
    assert!(err.contains("primary parent unwritable"), "{err}");
    assert!(err.contains("fallback staging failed"), "{err}");
    assert!(err.contains("fallback disk full"), "{err}");
    assert!(
        err.contains(&expected_source.display().to_string()),
        "{err}"
    );
    assert!(err.contains(".busbar-release-assets-"), "{err}");
    assert!(err.contains(" -> "), "{err}");
}

#[test]
fn fixture_git_isolation_removes_repo_override_env_vars() {
    let removals = git_env_remove();
    for key in ISOLATED_GIT_ENV_VARS {
        assert!(removals.iter().any(|item| item == key), "missing {key}");
    }
    let sys = system();
    for key in ISOLATED_GIT_ENV_VARS {
        assert!(
            sys.env_remove.iter().any(|item| item == key),
            "System missing {key}"
        );
    }
    let f = Fixture::new();
    f.init();
    let mut cmd = Command::new("git");
    cmd.args(["rev-parse", "--show-toplevel"])
        .current_dir(&f.root)
        .env("GIT_DIR", "/nonexistent/git-dir")
        .env("GIT_WORK_TREE", "/nonexistent/work-tree")
        .env("GIT_INDEX_FILE", "/nonexistent/index")
        .env("GIT_COMMON_DIR", "/nonexistent/common")
        .env("GIT_OBJECT_DIRECTORY", "/nonexistent/objects");
    isolate_git(&mut cmd);
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::canonicalize(String::from_utf8_lossy(&output.stdout).trim()).unwrap(),
        fs::canonicalize(&f.root).unwrap()
    );
}

/// Rebuild archive `names[index]` around `binary` and refresh SHA256SUMS.
fn replace_archive(directory: &Path, names: &[String], index: usize, member: &str, binary: &[u8]) {
    let scratch = temp();
    let binary_path = scratch.path().join("binary");
    let license = scratch.path().join("LICENSE");
    fs::write(&binary_path, binary).unwrap();
    fs::write(&license, b"Apache-2.0\n").unwrap();
    write_tar_gz(
        &directory.join(&names[index]),
        &[
            Member {
                name: member,
                path: &binary_path,
                mode: 0o755,
            },
            Member {
                name: "LICENSE",
                path: &license,
                mode: 0o644,
            },
        ],
    )
    .unwrap();
    let sums: String = names[..names.len() - 1]
        .iter()
        .map(|name| checksum_line(&directory.join(name)).unwrap())
        .collect();
    fs::write(directory.join("SHA256SUMS"), sums).unwrap();
}

#[test]
fn provider_executables_require_file_backed_entry_points() {
    for (system, kind, execute, entry) in [
        ("linux", 16, 68, 24),          // e_type, p_flags, e_entry
        ("darwin", 12, 92, 248),        // filetype, initprot, RIP
        ("windows", 0x96, 0x1af, 0xa8), // COFF flags, section flags, entry RVA
    ] {
        let check = |bytes: &[u8]| check_executable(bytes, system, "amd64");
        let binary = executable(system, "amd64", b"x");
        check(&binary).unwrap();
        assert!(check(&binary[..binary.len() - 1]).is_err(), "{system}");

        // Moving the entry point one byte forward puts it just past the payload.
        for (field, value) in [(kind, 1), (execute, 0), (entry, binary[entry] + 1)] {
            let mut invalid = binary.clone();
            invalid[field] = value;
            assert!(check(&invalid).is_err(), "{system} field {field:#x}");
        }
    }
}

#[test]
fn windows_executables_require_aligned_headers_and_sections() {
    let check = |bytes: &[u8]| check_executable(bytes, "windows", "amd64");
    let mut binary = executable("windows", "amd64", b"xy");
    // Leave room to shift the raw data pointer without failing the file bounds check.
    binary.push(0);
    check(&binary).unwrap();
    for (field, value) in [
        (0xb8, 0u32),    // SectionAlignment
        (0xbc, 0),       // FileAlignment
        (0xb8, 0x1800),  // Non-power-of-two section alignment
        (0xbc, 0x300),   // Non-power-of-two file alignment
        (0xbc, 0x100),   // Below the file alignment minimum
        (0xbc, 0x20000), // Above the file alignment maximum
        (0xb8, 0x100),   // SectionAlignment < FileAlignment
        (0xb8, 0x800),   // Sub-page alignments must match
        (0xb8, 0x200),   // Sub-page raw offset must match the RVA
        (0xd0, 0x1fff),  // SizeOfImage
        (0xd4, 0x1ff),   // SizeOfHeaders
        (0x194, 0xfff),  // VirtualAddress (entry still inside the section)
        (0x198, 0x1ff),  // SizeOfRawData
        (0x19c, 0x201),  // PointerToRawData
    ] {
        let mut invalid = binary.clone();
        invalid[field..field + 4].copy_from_slice(&value.to_le_bytes());
        assert!(check(&invalid).is_err(), "field {field:#x} = {value:#x}");
    }

    // A sub-page image is valid when the section maps directly from its file offset.
    for field in [0xa8, 0xb8, 0x194] {
        binary[field..field + 4].copy_from_slice(&0x200u32.to_le_bytes());
    }
    binary[0xd0..0xd4].copy_from_slice(&0x400u32.to_le_bytes());
    check(&binary).unwrap();
}

#[test]
fn provider_publication_rejects_unusable_provider_binaries() {
    let unix = "pulumi-resource-busbar";
    let windows = "pulumi-resource-busbar.exe";
    let mut empty_elf = vec![0u8; 64];
    empty_elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    empty_elf[18..20].copy_from_slice(&0xb7u16.to_le_bytes());
    for (index, member, binary, needle) in [
        (1, unix, empty_elf, "not a 64-bit little-endian ELF"),
        (
            1,
            unix,
            b"#!/bin/sh\necho fixture\n".to_vec(),
            "not a 64-bit little-endian ELF",
        ),
        (1, unix, Vec::new(), "not a 64-bit little-endian ELF"),
        (
            1,
            unix,
            executable("linux", "amd64", b"x"),
            "not linux/arm64",
        ),
        (
            3,
            unix,
            executable("linux", "arm64", b"x"),
            "not a 64-bit little-endian Mach-O",
        ),
        (
            2,
            unix,
            executable("darwin", "arm64", b"x"),
            "not darwin/amd64",
        ),
        (
            5,
            windows,
            executable("windows", "amd64", b"x"),
            "not windows/arm64",
        ),
        (4, windows, b"MZ".to_vec(), "not a 64-bit little-endian PE"),
    ] {
        let f = Fixture::new();
        let (directory, names) = f.provider_assets();
        replace_archive(&directory, &names, index, member, &binary);
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| panic!("touched git or GitHub: {:?}", cmd.args)),
        )
        .with_stage_dir(&f.root);
        refused(release.publish_provider("0.2.0", &directory), needle);
    }
}

#[test]
fn provider_publication_refuses_prerelease_metadata() {
    for stage in ["view", "final"] {
        let f = Fixture::new();
        let (directory, names) = f.provider_assets();
        let published = Cell::new(false);
        let mut release = Release::new(
            &f.root,
            mock(|cmd: &Cmd| {
                if let Some(answer) = tagged(cmd) {
                    return answer;
                }
                if cmd.starts_with(&["gh", "release", "view"]) {
                    assert!(cmd.after("--json").unwrap().contains("isPrerelease"));
                    let metadata = provider_metadata(&[], true, false);
                    return ok(&if stage == "view" {
                        metadata.replace(r#""isPrerelease":false"#, r#""isPrerelease":true"#)
                    } else {
                        metadata
                    });
                }
                assert_eq!(stage, "final", "mutated a prerelease: {:?}", cmd.args);
                if cmd.starts_with(&["gh", "release", "upload"]) {
                    return ok("");
                }
                assert!(cmd.starts_with(&["gh", "api", "--hostname", "github.com", RELEASE_API]));
                if cmd.after("--method") == Some("PATCH") {
                    published.set(true);
                    return ok("");
                }
                ok(&provider_metadata(&names, true, true)
                    .replace(r#""prerelease":false"#, r#""prerelease":true"#))
            }),
        )
        .with_stage_dir(&f.root);
        refused(
            release.publish_provider("0.2.0", &directory),
            "release v0.2.0 is marked as a prerelease",
        );
        assert!(!published.get());
    }
}

#[test]
fn provider_publication_refuses_additions_to_published_releases() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| {
            if let Some(answer) = tagged(cmd) {
                return answer;
            }
            if cmd.starts_with(&["gh", "release", "view"]) {
                return ok(&provider_metadata(&names[..3], false, false));
            }
            if let Some(path) = &cmd.stdout_file {
                fs::copy(directory.join(path.file_name().unwrap()), path).unwrap();
                return ok("");
            }
            panic!("changed a published release: {:?}", cmd.args);
        }),
    )
    .with_stage_dir(&f.root);
    refused(
        release.publish_provider("0.2.0", &directory),
        &format!("published release v0.2.0 is missing assets {}", names[3]),
    );
}

#[test]
fn provider_publication_reports_unreadable_assets_with_their_path() {
    let f = Fixture::new();
    let (directory, names) = f.provider_assets();
    let mut release = Release::new(
        &f.root,
        mock(|cmd: &Cmd| panic!("touched git or GitHub: {:?}", cmd.args)),
    )
    .with_stage_dir(&f.root);
    fs::remove_file(directory.join(&names[2])).unwrap();
    fs::create_dir(directory.join(&names[2])).unwrap();
    refused(
        release.publish_provider("0.2.0", &directory),
        &format!(
            "release asset is not a regular file: {}",
            directory.join(&names[2]).display()
        ),
    );
    fs::remove_dir(directory.join(&names[2])).unwrap();
    refused(
        release.publish_provider("0.2.0", &directory),
        &format!("missing release asset: {}", names[2]),
    );
    // A destination that is not searchable is an I/O failure, not a missing asset.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o000)).unwrap();
    // Root ignores the mode; only then would the lookup succeed.
    let result = fs::symlink_metadata(directory.join(&names[0]))
        .is_err()
        .then(|| release.publish_provider("0.2.0", &directory));
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    if let Some(result) = result {
        match result {
            Err(Error::Failure(message)) => {
                assert!(message.contains(&names[0]), "{message}");
                assert!(!message.contains("missing release asset"), "{message}");
            }
            other => panic!("expected an I/O failure, got {other:?}"),
        }
    }
}

fn gzip_to(path: &Path, bytes: &[u8]) {
    use std::io::Write as _;
    let mut child = Command::new("gzip")
        .args(["-n", "-c"])
        .stdin(std::process::Stdio::piped())
        .stdout(fs::File::create(path).unwrap())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn verify_tar_gz_rejects_wrong_members_and_damaged_streams() {
    let scratch = temp();
    let binary = scratch.path().join("binary");
    let license = scratch.path().join("LICENSE");
    fs::write(&binary, vec![7u8; 2000]).unwrap();
    fs::write(&license, b"Apache-2.0\n").unwrap();
    fn member<'a>(name: &'a str, path: &'a Path) -> Member<'a> {
        Member {
            name,
            path,
            mode: 0o644,
        }
    }
    let expected = ["pulumi-resource-busbar.exe", "LICENSE"];
    let archive = scratch.path().join("archive.tar.gz");
    for (members, needle) in [
        (
            vec![
                member("pulumi-resource-busbar", &binary),
                member("LICENSE", &license),
            ],
            "do not match expected",
        ),
        (
            vec![member("pulumi-resource-busbar.exe", &binary)],
            "do not match expected",
        ),
        (
            vec![
                member("pulumi-resource-busbar.exe", &binary),
                member("LICENSE", &license),
                member("extra", &license),
            ],
            "do not match expected",
        ),
    ] {
        write_tar_gz(&archive, &members).unwrap();
        let error = sdk_tool::archive::verify_tar_gz(&archive, &expected).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
    let mut tar = Vec::new();
    sdk_tool::archive::write_tar(
        &mut tar,
        &[
            member("pulumi-resource-busbar.exe", &binary),
            member("LICENSE", &license),
        ],
    )
    .unwrap();
    gzip_to(&archive, &tar);
    sdk_tool::archive::verify_tar_gz(&archive, &expected).unwrap();
    let mut corrupt = tar.clone();
    corrupt[0] ^= 1;
    for (bytes, needle) in [
        (corrupt, "tar header checksum mismatch"),
        (tar[..512 + 100].to_vec(), "truncated tar member"),
    ] {
        gzip_to(&archive, &bytes);
        let error = sdk_tool::archive::verify_tar_gz(&archive, &expected).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
    // A damaged gzip stream reports gzip's own diagnostic.
    gzip_to(&archive, &tar);
    let compressed = fs::read(&archive).unwrap();
    fs::write(&archive, &compressed[..compressed.len() / 2]).unwrap();
    let error = sdk_tool::archive::verify_tar_gz(&archive, &expected).unwrap_err();
    assert!(error.contains("gzip decompression failed"), "{error}");
}

#[test]
fn verify_tar_gz_rejects_ustar_prefix() {
    // Extractors join the prefix field to the name: other/dir + LICENSE is not LICENSE.
    let scratch = temp();
    let binary = scratch.path().join("binary");
    let license = scratch.path().join("license");
    fs::write(&binary, vec![7u8; 2000]).unwrap();
    fs::write(&license, b"Apache-2.0\n").unwrap();
    let expected = ["pulumi-resource-busbar", "LICENSE"];
    let mut tar = Vec::new();
    sdk_tool::archive::write_tar(
        &mut tar,
        &[
            Member {
                name: expected[0],
                path: &binary,
                mode: 0o755,
            },
            Member {
                name: expected[1],
                path: &license,
                mode: 0o644,
            },
        ],
    )
    .unwrap();
    let archive = scratch.path().join("archive.tar.gz");
    gzip_to(&archive, &tar);
    sdk_tool::archive::verify_tar_gz(&archive, &expected).unwrap();
    // The second header follows the first one and its 2000 bytes padded to 2048.
    for (offset, name) in [(0, expected[0]), (512 + 2048, expected[1])] {
        let mut prefixed = tar.clone();
        let header = &mut prefixed[offset..offset + 512];
        assert_eq!(field(&header[..100]), name);
        header[345..354].copy_from_slice(b"other/dir");
        header[148..156].fill(b' ');
        let sum: u64 = header.iter().map(|&byte| u64::from(byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        gzip_to(&archive, &prefixed);
        let result = sdk_tool::archive::verify_tar_gz(&archive, &expected);
        assert!(
            matches!(&result, Err(error) if error.contains("unsupported tar member path prefix")),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn archives_refuse_destinations_with_unrelated_entries() {
    let f = Fixture::new();
    f.write("provider/resources.go", "package busbar\n");
    f.write("LICENSE", "license");
    f.init();
    let (directory, names) = f.provider_assets();
    let builds = Cell::new(0);
    let mut release = Release::new(&f.root, git_with_fake_builds(&builds));
    let check = |release: &mut Release<_>, needle: &str| {
        let before = snapshot(&directory);
        refused(release.archives("0.2.0", &directory), needle);
        assert!(snapshot(&directory) == before, "destination changed");
    };
    f.write("dist/notes.txt", "keep me");
    check(&mut release, "unrelated entry");
    fs::remove_file(directory.join("notes.txt")).unwrap();
    fs::remove_file(directory.join(&names[0])).unwrap();
    fs::create_dir(directory.join(&names[0])).unwrap();
    f.write(&format!("dist/{}/inside", names[0]), "keep me");
    check(&mut release, "unrelated entry");
    let file_destination = f.root.join("dist-file");
    fs::write(&file_destination, "keep me").unwrap();
    refused(
        release.archives("0.2.0", &file_destination),
        "archive destination must be a directory",
    );
    assert_eq!(read(&file_destination), "keep me");
}

#[test]
fn prepare_leaves_no_partial_edit_when_staging_fails() {
    let f = Fixture::new();
    f.init();
    let before = f.stamped_files();
    // The Go plugin manifest is staged last; its directory refuses new files.
    let locked = f.root.join("sdk/go/busbar");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let writable = fs::write(locked.join("probe"), "").is_ok();
    let result = f.release().prepare("0.2.0");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if writable {
        return; // Permissions are not enforced (root); nothing to test.
    }
    assert!(matches!(result, Err(Error::Failure(_))), "{result:?}");
    assert_eq!(f.stamped_files(), before);
    let leftovers: Vec<_> = snapshot(&f.root.join("sdk"))
        .into_keys()
        .filter(|path| path.to_string_lossy().contains(".sdk-tool-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}
