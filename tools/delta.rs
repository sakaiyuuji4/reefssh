//! Offline release helper. The application only includes the shared decoder.
#[path = "../src/update/delta.rs"]
mod delta;

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn load(path: &Path) -> Result<Vec<u8>> {
    let (mut file, size) = delta::input(path)?;
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn record(out: &mut impl Write, op: u8, length: usize, data: &[u8]) -> Result<()> {
    out.write_all(&[op])?;
    out.write_all(&u32::try_from(length)?.to_le_bytes())?;
    out.write_all(data)?;
    Ok(())
}

fn literal(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    if !bytes.is_empty() {
        record(out, delta::LITERAL, bytes.len(), bytes)?;
    }
    Ok(())
}

fn encode(out: &mut impl Write, base: &[u8], target: &[u8], digest: &[u8; 32]) -> Result<()> {
    out.write_all(delta::MAGIC)?;
    out.write_all(&u32::try_from(base.len())?.to_le_bytes())?;
    out.write_all(&u32::try_from(target.len())?.to_le_bytes())?;
    out.write_all(&Sha256::digest(base))?;
    out.write_all(digest)?;

    // Index aligned 8-byte windows, then slide one byte at a time in the target.
    // Collisions only lose compression: every match is compared byte for byte.
    let words = base.as_chunks::<8>().0;
    let slots = words.len().next_power_of_two().clamp(2, 1 << 24);
    let mut offsets = vec![u32::MAX; slots];
    let slot = |word: &[u8; 8]| {
        let hash = u64::from_le_bytes(*word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (hash >> (64 - slots.ilog2())) as usize
    };
    for (i, word) in words.iter().enumerate() {
        offsets[slot(word)] = (i * 8) as u32;
    }

    let mut start = 0;
    let mut pos = 0;
    let mut next = 0;
    while let Some(word) = target[pos..].first_chunk::<8>() {
        // Zero-filled disk images and executable padding need no source reads.
        if *word == [word[0]; 8] {
            let run = 8 + target[pos + 8..]
                .iter()
                .take_while(|&&b| b == word[0])
                .count();
            if run >= 16 {
                literal(out, &target[start..pos])?;
                record(out, delta::FILL, run, &word[..1])?;
                pos += run;
                next += pos - start;
                start = pos;
                continue;
            }
        }
        // Prefer a nearby match after a small change, even for common instructions.
        let predicted = next + (pos - start);
        let old = if base.get(predicted..).is_some_and(|b| b.starts_with(word)) {
            predicted
        } else {
            offsets[slot(word)] as usize
        };
        let Some(source) = base.get(old..).and_then(|b| b.strip_prefix(word)) else {
            pos += 1;
            continue;
        };
        let after = source
            .iter()
            .zip(&target[pos + 8..])
            .take_while(|(a, b)| a == b)
            .count();
        let before = base[..old]
            .iter()
            .rev()
            .zip(target[start..pos].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let length = before + 8 + after;
        // A copy costs nine bytes and can split a literal into two records.
        if length < 16 {
            pos += 1;
            continue;
        }
        literal(out, &target[start..pos - before])?;
        record(
            out,
            delta::COPY,
            length,
            &u32::try_from(old - before)?.to_le_bytes(),
        )?;
        pos += 8 + after;
        next = old + 8 + after;
        start = pos;
    }
    literal(out, &target[start..])
}

fn generate(base: &Path, target: &Path, patch: &Path) -> Result<()> {
    let old = load(base)?;
    let new = load(target)?;
    let digest = Sha256::digest(&new).into();
    delta::create(patch, |out| encode(out, &old, &new, &digest))?;
    drop((old, new));
    let replay = patch.with_extension(format!("replay-{}.tmp", std::process::id()));
    if let Err(error) = delta::apply(base, patch, &replay, Some(&digest)) {
        let _ = fs::remove_file(patch);
        return Err(error);
    }
    fs::remove_file(replay)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [base, target, patch] = args.as_slice() else {
        bail!("Usage: reefssh-delta BASE TARGET OUTPUT.delta")
    };
    generate(base, target, patch)?;
    let size = patch.metadata()?.len();
    println!("Verified {} ({} bytes)", patch.display(), size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_moved_ranges_zero_padding_and_unaligned_edits() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("reef-delta-tool-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let base = dir.join("base");
        let target = dir.join("target");
        let patch = dir.join("patch.delta");
        let old: Vec<u8> = (0..65_536u32)
            .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
            .collect();
        let mut new = b"new".to_vec();
        new.extend_from_slice(&old[100_003..]);
        new.resize(new.len() + 130_000, 0);
        new.extend_from_slice(&old[..100_003]);
        new.extend_from_slice(b"tail");
        fs::write(&base, old)?;
        fs::write(&target, &new)?;
        generate(&base, &target, &patch)?;
        assert!(patch.metadata()?.len() < 1024);
        let replay = dir.join("replay");
        delta::apply(&base, &patch, &replay, Some(&Sha256::digest(&new).into()))?;
        assert_eq!(fs::read(replay)?, new);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
