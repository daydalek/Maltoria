//! Protocol 1: fixed raw blocks, represented by digest strings.
//! Protocol 2: FastCDC boundaries, independent Zstandard frames only when
//! smaller. The transport key always hashes the bytes actually stored.
use super::{CHUNK, Remote, bad, hash_ok, sha};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{self, Read},
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct PackCache {
    entries: Mutex<VecDeque<(String, Arc<Vec<u8>>)>>,
}

impl PackCache {
    const CAPACITY: usize = 4;

    fn get(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        let mut entries = self.entries.lock().ok()?;
        let pos = entries.iter().position(|(k, _)| k == key)?;
        let item = entries.remove(pos)?;
        let bytes = item.1.clone();
        entries.push_back(item);
        Some(bytes)
    }

    fn insert(&self, key: String, bytes: Arc<Vec<u8>>) {
        if let Ok(mut entries) = self.entries.lock() {
            if let Some(pos) = entries.iter().position(|(k, _)| k == &key) {
                entries.remove(pos);
            }
            if entries.len() >= Self::CAPACITY {
                entries.pop_front();
            }
            entries.push_back((key, bytes));
        }
    }
}

const MIN: u32 = 64 << 10;
const AVG: u32 = 256 << 10;
const MAX: u32 = 1 << 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Block {
    Fixed(String),
    // Stored digest, uncompressed length, stored length. Equal lengths mean raw.
    Content(String, u32, u32),
    // pack digest, offset, stored length, raw length.
    Packed(String, u32, u32, u32),
}

impl Block {
    pub(super) fn validate_all(blocks: &[Self], format: u32, size: u64) -> io::Result<()> {
        let mut left = size;
        for block in blocks {
            let valid = match block {
                Self::Fixed(key) => format == 1 && hash_ok(key),
                Self::Content(key, raw, stored) => {
                    (format == 2 || format == 3)
                        && hash_ok(key)
                        && *stored > 0
                        && stored <= raw
                        && *raw <= MAX
                        && (*raw >= MIN || u64::from(*raw) == left)
                }
                Self::Packed(key, _, stored, raw) => {
                    format == 3
                        && hash_ok(key)
                        && *stored > 0
                        && stored <= raw
                        && *raw < 128 * 1024
                        && u64::from(*raw) == left
                }
            };
            if !valid || left == 0 {
                return Err(bad("invalid remote chunk descriptor"));
            }
            left = left
                .checked_sub(block.len(left) as u64)
                .ok_or_else(|| bad("oversized chunk sequence"))?;
        }
        if left != 0 {
            return Err(bad("incomplete chunk sequence"));
        }
        Ok(())
    }

    pub(super) fn len(&self, left: u64) -> usize {
        match self {
            Self::Fixed(_) => left.min(CHUNK as u64) as usize,
            Self::Content(_, raw, _) | Self::Packed(_, _, _, raw) => *raw as usize,
        }
    }

    pub(super) fn key(&self) -> &str {
        match self {
            Self::Fixed(key) | Self::Content(key, ..) | Self::Packed(key, ..) => key,
        }
    }

    pub(super) fn stored_len(&self, left: u64) -> usize {
        match self {
            Self::Fixed(_) => self.len(left),
            Self::Content(_, _, stored) | Self::Packed(_, _, stored, _) => *stored as usize,
        }
    }

    pub(super) fn decode(&self, data: Vec<u8>, left: u64) -> io::Result<Vec<u8>> {
        let raw = self.len(left);
        let stored = self.stored_len(left);
        if data.len() != stored {
            return Err(bad("remote chunk length mismatch"));
        }
        if raw == stored {
            return Ok(data);
        }
        // The descriptor has already been bounded. Never allocate from a
        // frame's advertised size, or accept concatenated/trailing frames.
        if zstd::zstd_safe::find_frame_compressed_size(&data).ok() != Some(stored) {
            return Err(bad("invalid compressed block"));
        }
        let decoded = zstd::bulk::decompress(&data, raw)?;
        if decoded.len() != raw {
            return Err(bad("decoded length mismatch"));
        }
        Ok(decoded)
    }

    pub(super) fn read(
        &self,
        remote: &Remote,
        left: u64,
        packs: Option<&PackCache>,
    ) -> io::Result<Vec<u8>> {
        match self {
            Self::Packed(key, offset, stored, raw) => {
                let pack = if let Some(cached) = packs.and_then(|c| c.get(key)) {
                    cached
                } else {
                    let fetched = Arc::new(remote.fetch("data", key, key, 2 * 1024 * 1024)?);
                    if let Some(cache) = packs {
                        cache.insert(key.clone(), fetched.clone());
                    }
                    fetched
                };
                let start = *offset as usize;
                let end = start
                    .checked_add(*stored as usize)
                    .ok_or_else(|| bad("invalid packed block"))?;
                let slice = pack
                    .get(start..end)
                    .ok_or_else(|| bad("packed block exceeds pack"))?
                    .to_vec();
                Self::Content(key.clone(), *raw, *stored).decode(slice, left)
            }
            _ => {
                let stored = self.stored_len(left);
                let data = remote.fetch("data", self.key(), self.key(), stored)?;
                self.decode(data, left)
            }
        }
    }
}

/// Only the first pass needs to discover boundaries. The second reads these
/// exact lengths and verifies the raw digest before encoding a new block.
#[derive(Clone)]
pub(super) struct Part {
    pub digest: String,
    pub len: usize,
}

impl Part {
    pub(super) fn encode(&self, bytes: Vec<u8>, incremental: bool) -> io::Result<(Block, Vec<u8>)> {
        if !incremental {
            return Ok((Block::Fixed(self.digest.clone()), bytes));
        }
        let raw = bytes.len() as u32;
        if raw >= 64 {
            let compressed = zstd::bulk::compress(&bytes, 3)?;
            if compressed.len() < bytes.len() {
                return Ok((
                    Block::Content(sha(&compressed), raw, compressed.len() as u32),
                    compressed,
                ));
            }
        }
        Ok((Block::Content(self.digest.clone(), raw, raw), bytes))
    }
}

pub(super) fn scan(
    input: &mut impl Read,
    size: u64,
    incremental: bool,
    mut visit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    if incremental && size > u64::from(MIN) {
        let stream = fastcdc::v2020::StreamCDC::new(input.take(size), MIN, AVG, MAX);
        for chunk in stream {
            visit(&chunk.map_err(io::Error::other)?.data)?;
        }
    } else {
        let mut left = size;
        while left > 0 {
            let len = left.min(CHUNK as u64) as usize;
            let mut bytes = vec![0; len];
            input.read_exact(&mut bytes)?;
            visit(&bytes)?;
            left -= len as u64;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_format_limits_totals_and_compression_before_decoding() {
        let key = sha(b"test");
        let valid = Block::Content(key.clone(), MIN, 10);
        assert!(Block::validate_all(&[valid.clone()], 2, MIN as u64).is_ok());
        assert!(Block::validate_all(&[valid.clone()], 1, MIN as u64).is_err());
        assert!(Block::validate_all(&[valid], 2, 1).is_err());
        assert!(Block::validate_all(&[], 2, 1).is_err());
        assert!(Block::validate_all(&[], 2, 0).is_ok());
        for (raw, stored) in [(0, 0), (100, 0), (10, 11), (MAX + 1, 100)] {
            let invalid = Block::Content(key.clone(), raw, stored);
            assert!(Block::validate_all(&[invalid], 2, raw as u64).is_err());
        }
        assert!(Block::validate_all(&[Block::Fixed(key.clone())], 2, 1).is_err());
        let packed = Block::Packed(key, 0, 2, 2);
        assert!(Block::validate_all(&[packed.clone()], 3, 2).is_ok());
        assert!(Block::validate_all(&[packed], 2, 2).is_err());
    }
}
