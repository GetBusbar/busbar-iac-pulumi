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
    use std::ffi::{c_char, c_int, c_uint, CString};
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
