//! Deterministic provider archives: a ustar stream (uid/gid 0, empty owner
//! names, mtime 0, fixed modes) compressed by `gzip -n` (no name, mtime 0).

use std::fs::{self, File};
use std::io::Write;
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
    let mut written = 0usize;
    for member in members {
        let data =
            fs::read(member.path).map_err(|error| format!("{}: {error}", member.path.display()))?;
        let header = header(member.name, member.mode, data.len() as u64)?;
        let padding = (BLOCK - data.len() % BLOCK) % BLOCK;
        put(out, &header)?;
        put(out, &data)?;
        put(out, &vec![0u8; padding])?;
        written += BLOCK + data.len() + padding;
    }
    // Two zero blocks end the archive; pad the end to a whole record.
    let end = written + 2 * BLOCK;
    let tail = 2 * BLOCK + (RECORD - end % RECORD) % RECORD;
    put(out, &vec![0u8; tail])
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
