//! Deterministic provider archives: a ustar stream (uid/gid 0, empty owner
//! names, mtime 0, fixed modes) compressed by `gzip -n` (no name, mtime 0).

use std::fs::File;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

const BLOCK: usize = 512;
/// Pad the archive to whole 20-block records, as tar implementations do.
const RECORD: usize = BLOCK * 20;

pub struct Member<'a> {
    pub name: &'a str,
    pub path: &'a Path,
    pub mode: u32,
}

fn octal(field: &mut [u8], value: u64) -> Result<(), String> {
    let digits = field.len() - 1;
    let text = format!("{value:0digits$o}");
    if text.len() > digits {
        return Err(format!("{value} does not fit a {digits}-digit tar field"));
    }
    field[..digits].copy_from_slice(text.as_bytes());
    field[digits] = 0;
    Ok(())
}

pub fn header(name: &str, mode: u32, size: u64) -> Result<[u8; BLOCK], String> {
    if name.is_empty() || name.len() >= 100 || !name.is_ascii() {
        return Err(format!("unsupported tar member name {name:?}"));
    }
    let mut header = [0u8; BLOCK];
    header[..name.len()].copy_from_slice(name.as_bytes());
    octal(&mut header[100..108], u64::from(mode))?;
    octal(&mut header[108..116], 0)?;
    octal(&mut header[116..124], 0)?;
    octal(&mut header[124..136], size)?;
    octal(&mut header[136..148], 0)?;
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    octal(&mut header[329..337], 0)?;
    octal(&mut header[337..345], 0)?;
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    let checksum = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(checksum.as_bytes());
    Ok(header)
}

pub fn write_tar<W: Write>(out: &mut W, members: &[Member]) -> Result<(), String> {
    let block = BLOCK as u64;
    let mut written = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    for member in members {
        let failure = |error| format!("{}: {error}", member.path.display());
        let mut file = File::open(member.path).map_err(failure)?;
        let before = file.metadata().map_err(failure)?;
        if !before.is_file() {
            return Err(format!(
                "{}: expected a regular file",
                member.path.display()
            ));
        }
        let size = before.len();
        put(out, &header(member.name, member.mode, size)?)?;
        let mut contents = (&mut file).take(size);
        while contents.limit() != 0 {
            let count = contents.limit().min(buffer.len() as u64) as usize;
            contents.read_exact(&mut buffer[..count]).map_err(failure)?;
            put(out, &buffer[..count])?;
        }
        let after = file.metadata().map_err(failure)?;
        let changed = size != after.len()
            || before.modified().map_err(failure)? != after.modified().map_err(failure)?;
        #[cfg(unix)]
        let changed =
            changed || (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec());
        if changed {
            return Err(format!("{} changed while archiving", member.path.display()));
        }
        let padding = (block - size % block) % block;
        put(out, &[0u8; BLOCK][..padding as usize])?;
        written += block + size + padding;
    }
    // Two zero blocks end the archive; pad the end to a whole record.
    let end = written + 2 * block;
    let tail = 2 * BLOCK + (RECORD - (end % RECORD as u64) as usize) % RECORD;
    put(out, &[0u8; RECORD + 2 * BLOCK][..tail])
}

fn put<W: Write>(out: &mut W, bytes: &[u8]) -> Result<(), String> {
    out.write_all(bytes)
        .map_err(|error| format!("writing tar stream: {error}"))
}

/// Write `members` as a gzip-compressed tar archive at `destination`.
pub fn write_tar_gz(destination: &Path, members: &[Member]) -> Result<(), String> {
    let file =
        File::create(destination).map_err(|error| format!("{}: {error}", destination.display()))?;
    let mut child = Command::new("gzip")
        .args(["-n", "-9", "-c"])
        .stdin(Stdio::piped())
        .stdout(file)
        .spawn()
        .map_err(|error| format!("gzip: {error}"))?;
    let written = match child.stdin.take() {
        Some(mut stdin) => write_tar(&mut stdin, members),
        None => Err("gzip: no stdin".to_string()),
    };
    let status = child.wait().map_err(|error| format!("gzip: {error}"))?;
    written?;
    if !status.success() {
        return Err(format!("gzip failed: {status}"));
    }
    Ok(())
}

fn read_block<R: Read>(reader: &mut R) -> Result<Option<[u8; BLOCK]>, String> {
    let mut block = [0u8; BLOCK];
    let mut filled = 0;
    while filled < BLOCK {
        let count = reader
            .read(&mut block[filled..])
            .map_err(|error| format!("reading tar stream: {error}"))?;
        if count == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err("truncated tar block".to_string())
            };
        }
        filled += count;
    }
    Ok(Some(block))
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    let trimmed = std::str::from_utf8(field)
        .map_err(|_| "non-UTF-8 tar header numeric field".to_string())?
        .trim_matches(|ch: char| ch == '\0' || ch == ' ');
    if trimmed.is_empty() {
        return Err("empty tar header numeric field".to_string());
    }
    u64::from_str_radix(trimmed, 8)
        .map_err(|error| format!("invalid octal tar header field {trimmed:?}: {error}"))
}

fn skip_exact<R: Read>(reader: &mut R, mut remaining: u64) -> Result<(), String> {
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let count = reader
            .read(&mut buffer[..want])
            .map_err(|error| format!("reading tar member: {error}"))?;
        if count == 0 {
            return Err("truncated tar member".to_string());
        }
        remaining -= count as u64;
    }
    Ok(())
}

/// Bytes kept from the start of each member: enough for executable headers.
const HEAD: usize = 4096;

struct Entry {
    name: String,
    head: Vec<u8>,
}

fn parse_tar<R: Read>(reader: &mut R, expected_members: &[&str]) -> Result<Vec<Entry>, String> {
    let mut seen = Vec::new();
    let mut entries = Vec::new();
    let mut ended = false;
    while let Some(header) = read_block(reader)? {
        if header.iter().all(|&byte| byte == 0) {
            let Some(second) = read_block(reader)? else {
                return Err("tar archive missing second end-of-archive zero block".to_string());
            };
            if !second.iter().all(|&byte| byte == 0) {
                return Err("unexpected non-zero block after tar end-of-archive marker".to_string());
            }
            while let Some(padding) = read_block(reader)? {
                if !padding.iter().all(|&byte| byte == 0) {
                    return Err("unexpected trailing data after tar end-of-archive".to_string());
                }
            }
            ended = true;
            break;
        }
        if &header[257..263] != b"ustar\0" && &header[257..263] != b"ustar " {
            return Err("tar header missing ustar magic".to_string());
        }
        let recorded = parse_octal(&header[148..156])?;
        let computed: u64 = header
            .iter()
            .enumerate()
            .map(|(index, &byte)| {
                if (148..156).contains(&index) {
                    u64::from(b' ')
                } else {
                    u64::from(byte)
                }
            })
            .sum();
        if computed != recorded {
            return Err("tar header checksum mismatch".to_string());
        }
        if !matches!(header[156], b'0' | 0) {
            return Err(format!(
                "unsupported tar member typeflag {:?}",
                header[156] as char
            ));
        }
        let name_end = header[..100]
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(100);
        let name = std::str::from_utf8(&header[..name_end])
            .map_err(|_| "non-UTF-8 tar member name".to_string())?;
        if name.is_empty() {
            return Err("empty tar member name".to_string());
        }
        let size = parse_octal(&header[124..136])?;
        let block = BLOCK as u64;
        let padding = (block - size % block) % block;
        let total = size
            .checked_add(padding)
            .ok_or_else(|| "tar member size overflow".to_string())?;
        let mut head = vec![0u8; size.min(HEAD as u64) as usize];
        reader.read_exact(&mut head).map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                "truncated tar member".to_string()
            } else {
                format!("reading tar member: {error}")
            }
        })?;
        skip_exact(reader, total - head.len() as u64)?;
        seen.push(name.to_string());
        entries.push(Entry {
            name: name.to_string(),
            head,
        });
    }
    if !ended {
        return Err("tar archive missing end-of-archive marker".to_string());
    }
    let matches = seen.len() == expected_members.len()
        && expected_members
            .iter()
            .all(|want| seen.iter().any(|got| got == want));
    if !matches {
        return Err(format!(
            "tar archive members {seen:?} do not match expected {expected_members:?}"
        ));
    }
    Ok(entries)
}

/// Verify that `path` is a valid gzip-compressed tar archive containing `expected_members`.
pub fn verify_tar_gz(path: &Path, expected_members: &[&str]) -> Result<(), String> {
    inspect_tar_gz(path, expected_members).map(drop)
}

/// Verify a provider archive: `binary` and LICENSE, with `binary` a 64-bit
/// executable for `system`/`arch`.
pub fn verify_provider_archive(
    path: &Path,
    binary: &str,
    system: &str,
    arch: &str,
) -> Result<(), String> {
    let entries = inspect_tar_gz(path, &[binary, "LICENSE"])?;
    let head = entries
        .iter()
        .find(|entry| entry.name == binary)
        .map_or(&[][..], |entry| entry.head.as_slice());
    check_executable(head, system, arch).map_err(|error| format!("{binary}: {error}"))
}

/// Check that `head` starts a 64-bit little-endian executable for `system`/`arch`.
pub fn check_executable(head: &[u8], system: &str, arch: &str) -> Result<(), String> {
    let u16_at = |offset: usize| {
        let bytes = head.get(offset..offset.checked_add(2)?)?;
        Some(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])))
    };
    let u32_at = |offset: usize| {
        let bytes = head.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let (format, machine) = match system {
        "linux" => {
            let elf = head.starts_with(b"\x7fELF") && head.get(4..6) == Some(&[2, 1][..]);
            ("ELF", if elf { u16_at(18) } else { None })
        }
        "darwin" => {
            let macho = head.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]);
            ("Mach-O", if macho { u32_at(4) } else { None })
        }
        "windows" => {
            let pe = u32_at(0x3c)
                .filter(|_| head.starts_with(b"MZ"))
                .map(|offset| offset as usize)
                .filter(|&offset| {
                    head.get(offset..offset.saturating_add(4)) == Some(&b"PE\0\0"[..])
                });
            ("PE", pe.and_then(|offset| u16_at(offset + 4)))
        }
        other => return Err(format!("unsupported target system {other}")),
    };
    let expected = match (system, arch) {
        ("linux", "amd64") => 0x3e,
        ("linux", "arm64") => 0xb7,
        ("darwin", "amd64") => 0x0100_0007,
        ("darwin", "arm64") => 0x0100_000c,
        ("windows", "amd64") => 0x8664,
        ("windows", "arm64") => 0xaa64,
        _ => return Err(format!("unsupported target {system}/{arch}")),
    };
    match machine {
        None => Err(format!("not a 64-bit little-endian {format} executable")),
        Some(found) if found != expected => {
            Err(format!("built for machine {found:#x}, not {system}/{arch}"))
        }
        Some(_) => Ok(()),
    }
}

fn inspect_tar_gz(path: &Path, expected_members: &[&str]) -> Result<Vec<Entry>, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut child = Command::new("gzip")
        .args(["-d", "-c"])
        .stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("gzip: {error}"))?;
    let parsed = match child.stdout.take() {
        Some(mut stdout) => parse_tar(&mut stdout, expected_members),
        None => Err("gzip: no stdout".to_string()),
    };
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let status = child.wait().map_err(|error| format!("gzip: {error}"))?;
    if status.success() {
        return parsed;
    }
    let detail = stderr_text.trim();
    let gzip_error = if detail.is_empty() {
        format!("gzip decompression failed: {status}")
    } else {
        format!("gzip decompression failed: {detail}")
    };
    #[cfg(unix)]
    let sigpipe = std::os::unix::process::ExitStatusExt::signal(&status) == Some(13);
    #[cfg(not(unix))]
    let sigpipe = false;
    match parsed {
        Ok(_) => Err(gzip_error),
        // A tar error stops reading early, so gzip's broken pipe is only its consequence.
        Err(tar_error) if sigpipe || detail.contains("Broken pipe") => Err(tar_error),
        Err(tar_error) => Err(format!("{gzip_error} ({tar_error})")),
    }
}

/// Publish a complete directory on the same filesystem, retaining the prior
/// directory at `staged` after an atomic exchange.
pub fn publish_set(staged: &Path, destination: &Path) -> std::io::Result<()> {
    match destination.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => exchange_directories(staged, destination),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "archive destination must be a directory",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::rename(staged, destination)
        }
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange_directories(left: &Path, right: &Path) -> std::io::Result<()> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn renamex_np(left: *const c_char, right: *const c_char, flags: c_uint) -> c_int;
    }
    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        fn renameat2(
            left_fd: c_int,
            left: *const c_char,
            right_fd: c_int,
            right: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }

    let left = CString::new(left.as_os_str().as_bytes())?;
    let right = CString::new(right.as_os_str().as_bytes())?;
    // Both arguments point to live NUL-terminated paths for the duration of the call.
    #[cfg(target_os = "macos")]
    let status = unsafe { renamex_np(left.as_ptr(), right.as_ptr(), 0x2) }; // RENAME_SWAP
    #[cfg(target_os = "linux")]
    let status = unsafe { renameat2(-100, left.as_ptr(), -100, right.as_ptr(), 0x2) }; // AT_FDCWD, RENAME_EXCHANGE
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange_directories(_left: &Path, _right: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic replacement of an existing archive directory requires macOS or Linux",
    ))
}
