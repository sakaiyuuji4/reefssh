//! Shared by the updater and the offline release tool. All integers are u32 LE.
//! Header: magic, source length, target length, source SHA-256, target SHA-256.
//! Records: opcode, length, then literal bytes, source offset, or a repeated byte.
use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

pub(super) const MAGIC: &[u8; 8] = b"REEFDLT1";
pub(super) const LITERAL: u8 = 0;
pub(super) const COPY: u8 = 1;
pub(super) const FILL: u8 = 2;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RECORDS: usize = 4_000_000;

pub(super) fn input(path: &Path) -> Result<(File, u32)> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && (1..=MAX_BYTES).contains(&meta.len()),
        "Invalid update file or size"
    );
    Ok((file, meta.len() as u32))
}

pub(super) fn create(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<()>,
) -> Result<()> {
    let mut out = BufWriter::with_capacity(64 * 1024, File::create_new(path)?);
    let result = (|| {
        write(&mut out)?;
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(())
    })();
    drop(out);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn apply(
    base: &Path,
    patch: &Path,
    target: &Path,
    expected: Option<&[u8; 32]>,
) -> Result<()> {
    let (mut source, size) = input(base)?;
    let (file, patch_len) = input(patch)?;
    let mut patch = BufReader::new(file);
    ensure!(read::<8>(&mut patch)? == *MAGIC, "Unknown delta format");
    ensure!(
        u32::from_le_bytes(read(&mut patch)?) == size,
        "Wrong base length"
    );
    let mut remaining = u32::from_le_bytes(read(&mut patch)?);
    ensure!(
        (1..=MAX_BYTES).contains(&u64::from(remaining)),
        "Invalid target size"
    );
    let old_hash = read::<32>(&mut patch)?;
    let new_hash = read::<32>(&mut patch)?;
    ensure!(
        expected.is_none_or(|digest| *digest == new_hash),
        "Unexpected target digest"
    );

    let mut digest = Sha256::new();
    let count = io::copy(&mut (&mut source).take(u64::from(size) + 1), &mut digest)?;
    ensure!(
        count == u64::from(size) && digest.finalize()[..] == old_hash,
        "Wrong base digest"
    );
    source.rewind()?;
    let mut source = BufReader::new(source);
    let mut cursor = 0;
    create(target, |out| {
        let mut digest = Sha256::new();
        let mut buf = [0; 32 * 1024];
        let mut records = 0;
        while remaining != 0 {
            records += 1;
            ensure!(records <= MAX_RECORDS, "Too many delta records");
            let [op] = read(&mut patch)?;
            let mut len = u32::from_le_bytes(read(&mut patch)?);
            ensure!(len != 0 && len <= remaining, "Invalid delta length");
            remaining -= len;
            match op {
                COPY => {
                    let offset = u32::from_le_bytes(read(&mut patch)?);
                    ensure!(
                        offset <= size && len <= size - offset,
                        "Invalid delta offset"
                    );
                    // Most copies skip only a few changed bytes. Reuse the read buffer.
                    source.seek_relative(i64::from(offset) - i64::from(cursor))?;
                    cursor = offset + len;
                }
                FILL => {
                    let n = buf.len().min(len as usize);
                    buf[..n].fill(read::<1>(&mut patch)?[0]);
                }
                LITERAL => {}
                _ => bail!("Unknown delta record"),
            }
            while len != 0 {
                let n = buf.len().min(len as usize);
                let chunk = &mut buf[..n];
                if op == COPY {
                    source.read_exact(chunk)?;
                } else if op == LITERAL {
                    patch.read_exact(chunk)?;
                }
                digest.update(&*chunk);
                out.write_all(chunk)?;
                len -= n as u32;
            }
        }
        ensure!(
            patch.stream_position()? == u64::from(patch_len),
            "Trailing delta data"
        );
        ensure!(digest.finalize()[..] == new_hash, "Wrong target digest");
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_deltas_never_replace_or_leave_a_target() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("reef-delta-check-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let base = dir.join("base");
        let patch = dir.join("patch");
        let target = dir.join("target");
        fs::write(&base, b"abcd")?;
        let expected = Sha256::digest(b"bc!00");
        let mut bytes = MAGIC.to_vec();
        bytes.extend(4u32.to_le_bytes());
        bytes.extend(5u32.to_le_bytes());
        bytes.extend(Sha256::digest(b"abcd"));
        bytes.extend(expected);
        let copy = bytes.len();
        bytes.extend([COPY, 2, 0, 0, 0, 1, 0, 0, 0]);
        bytes.extend([LITERAL, 1, 0, 0, 0, b'!']);
        bytes.extend([FILL, 2, 0, 0, 0, b'0']);
        let reject = |bad: &[u8]| -> Result<()> {
            fs::write(&patch, bad)?;
            assert!(apply(&base, &patch, &target, None).is_err());
            assert!(!target.try_exists()?);
            Ok(())
        };
        for index in [0, 8, 15, 16, 48, copy, copy + 1, copy + 5] {
            let mut bad = bytes.clone();
            bad[index] ^= if index == copy + 1 { 2 } else { 255 };
            reject(&bad)?;
        }
        let mut overflow = bytes.clone();
        overflow[copy + 5..copy + 9].fill(255);
        reject(&overflow)?;
        for end in [0, copy - 1, copy + 7, bytes.len() - 7, bytes.len() - 1] {
            reject(&bytes[..end])?;
        }
        reject(&[bytes.as_slice(), &[0]].concat())?;
        fs::write(&patch, bytes)?;
        assert!(apply(&base, &patch, &target, Some(&[0; 32])).is_err());
        assert!(!target.try_exists()?);
        apply(&base, &patch, &target, None)?;
        assert_eq!(fs::read(&target)?, b"bc!00");
        fs::write(&target, b"keep")?;
        assert!(apply(&base, &patch, &target, None).is_err());
        assert_eq!(fs::read(&target)?, b"keep");
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
