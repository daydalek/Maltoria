//! Bounded, seekable input for ZIPs and complete byte-split ZIPs.
use crate::{folded_path, invalid};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

const MAX_INPUTS: usize = 128;
const MAX_COMPRESSED: u64 = 64 << 30;
pub(super) const MAX_ENTRIES: usize = 50_000;
pub(super) const MAX_CENTRAL_BYTES: u64 = 32 << 20;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Fingerprint {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl Fingerprint {
    /// Compare file identity and content metadata, ignoring `ctime` which macOS
    /// extended attributes (e.g. quarantine/FinderInfo) can bump without changing bytes.
    pub(super) fn same_content(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && self.len == other.len
            && self.mtime == other.mtime
    }
}
impl From<&Metadata> for Fingerprint {
    fn from(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }
}
struct Part {
    file: File,
    at: u64,
    len: u64,
    fingerprint: Fingerprint,
}
pub(super) struct ZipInput {
    parts: Vec<Part>,
    pos: u64,
    len: u64,
}
impl ZipInput {
    pub(super) fn verify_unchanged(&self) -> io::Result<()> {
        for part in &self.parts {
            if Fingerprint::from(&part.file.metadata()?) != part.fingerprint {
                return Err(invalid("archive changed while being read"));
            }
        }
        Ok(())
    }
    fn open(
        paths: Vec<PathBuf>,
        remaining: &mut u64,
        seen: &mut BTreeSet<(u64, u64)>,
    ) -> io::Result<Self> {
        let mut parts = Vec::new();
        let mut len = 0;
        for path in paths {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)?;
            let m = file.metadata()?;
            if !m.is_file() || m.len() == 0 || !seen.insert((m.dev(), m.ino())) {
                return Err(invalid("parts must be nonempty, distinct regular files"));
            }
            *remaining = remaining
                .checked_sub(m.len())
                .ok_or_else(|| invalid("compressed archive size exceeds limit"))?;
            parts.push(Part {
                file,
                at: len,
                len: m.len(),
                fingerprint: (&m).into(),
            });
            len += m.len();
        }
        Ok(Self { parts, pos: 0, len })
    }
}
impl Read for ZipInput {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let index = self.parts.partition_point(|p| p.at <= self.pos) - 1;
        let p = &mut self.parts[index];
        let offset = self.pos - p.at;
        let cap = dst
            .len()
            .min(usize::try_from(p.len - offset).unwrap_or(usize::MAX));
        p.file.seek(SeekFrom::Start(offset))?;
        let n = p.file.read(&mut dst[..cap])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "archive part truncated",
            ));
        }
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for ZipInput {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let p = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .ok_or_else(|| invalid("invalid archive seek"))?;
        self.pos = p;
        Ok(p)
    }
}
pub(super) fn open_inputs(paths: &[PathBuf]) -> io::Result<Vec<ZipInput>> {
    if paths.is_empty() || paths.len() > MAX_INPUTS {
        return Err(invalid("select 1 to 128 archive files"));
    }
    let mut independent = BTreeMap::new();
    let mut split = BTreeMap::<String, (String, BTreeMap<usize, PathBuf>)>::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("invalid archive name"))?;
        if name.to_ascii_lowercase().ends_with(".zip") {
            if independent
                .insert(folded_path(name), path.clone())
                .is_some()
            {
                return Err(invalid("duplicate archive name"));
            }
        } else if let Some((base, suffix)) = name.rsplit_once('.')
            && base.to_ascii_lowercase().ends_with(".zip")
            && suffix.len() == 3
            && suffix.bytes().all(|b| b.is_ascii_digit())
        {
            let sequence = suffix.parse::<usize>().unwrap_or(0);
            let (spelling, group) = split
                .entry(folded_path(base))
                .or_insert_with(|| (base.to_owned(), BTreeMap::new()));
            if spelling != base || sequence == 0 || group.insert(sequence, path.clone()).is_some() {
                return Err(invalid("ambiguous split ZIP family"));
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "use the system archive opener for this format",
            ));
        }
    }
    let mut groups = BTreeMap::new();
    for (key, p) in independent {
        groups.insert(key, vec![p]);
    }
    for (key, (_, files)) in split {
        if groups.contains_key(&key) || files.keys().copied().ne(1..=files.len()) {
            return Err(invalid(
                "split ZIP parts must be consecutive starting at .001",
            ));
        }
        groups.insert(key, files.into_values().collect());
    }
    let mut remaining = MAX_COMPRESSED;
    let mut seen = BTreeSet::new();
    groups
        .into_values()
        .map(|p| ZipInput::open(p, &mut remaining, &mut seen))
        .collect()
}

// Check central directory size/count before ZIP metadata allocation.
// Accept conventional and ZIP64 single-disk layouts only.
pub(super) fn directory(reader: &mut (impl Read + Seek)) -> io::Result<(usize, u64, u64)> {
    const EOCD: &[u8] = b"PK\x05\x06";
    const ZIP64_LOC: &[u8] = b"PK\x06\x07";
    const ZIP64_END: &[u8] = b"PK\x06\x06";
    let len = reader.seek(SeekFrom::End(0))?;
    let tail_len = len.min(22 + 65535) as usize;
    let tail_start = len - tail_len as u64;
    reader.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0; tail_len];
    reader.read_exact(&mut tail)?;
    let positions: Vec<_> = tail
        .windows(22)
        .enumerate()
        .filter(|(i, w)| &w[..4] == EOCD && i + 22 + usize::from(u16_at(w, 20)) == tail.len())
        .map(|(i, _)| i)
        .collect();
    let &[i] = positions.as_slice() else {
        return Err(invalid("invalid ZIP end record"));
    };
    if tail[i + 22..].windows(4).any(|w| w == EOCD) {
        return Err(invalid("ambiguous ZIP end record"));
    }
    let end = &tail[i..i + 22];
    let disk = u16_at(end, 4);
    let cd_disk = u16_at(end, 6);
    let disk_entries = u16_at(end, 8);
    let total_entries = u16_at(end, 10);
    let end_at = tail_start + i as u64;
    let loc = end_at.checked_sub(20);
    let mut locator = [0; 20];
    if let Some(loc) = loc {
        reader.seek(SeekFrom::Start(loc))?;
        reader.read_exact(&mut locator)?;
    }
    let (count, bytes, start, expected_end) = if &locator[..4] == ZIP64_LOC {
        if (disk != 0 && disk != u16::MAX)
            || (cd_disk != 0 && cd_disk != u16::MAX)
            || (disk_entries != total_entries
                && disk_entries != u16::MAX
                && total_entries != u16::MAX)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "use the system opener for PKZIP spanning",
            ));
        }
        let zip64_at = u64_at(&locator, 8);
        if u32_at(&locator, 4) != 0
            || u32_at(&locator, 16) != 1
            || zip64_at.checked_add(56).is_none_or(|v| Some(v) > loc)
        {
            return Err(invalid("invalid ZIP64 locator"));
        }
        reader.seek(SeekFrom::Start(zip64_at))?;
        let mut record = [0; 56];
        reader.read_exact(&mut record)?;
        let record_len = u64_at(&record, 4);
        if &record[..4] != ZIP64_END
            || !(44..=65536).contains(&record_len)
            || zip64_at.checked_add(12 + record_len) != loc
            || u32_at(&record, 16) != 0
            || u32_at(&record, 20) != 0
            || u64_at(&record, 24) != u64_at(&record, 32)
        {
            return Err(invalid("invalid ZIP64 end record"));
        }
        (
            u64_at(&record, 32),
            u64_at(&record, 40),
            u64_at(&record, 48),
            zip64_at,
        )
    } else {
        if disk != 0 || cd_disk != 0 || disk_entries != total_entries {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "use the system opener for PKZIP spanning",
            ));
        }
        (
            u64::from(total_entries),
            u64::from(u32_at(end, 12)),
            u64::from(u32_at(end, 16)),
            end_at,
        )
    };
    if count == 0
        || count > MAX_ENTRIES as u64
        || bytes > MAX_CENTRAL_BYTES
        || bytes < count * 46
        || start.checked_add(bytes) != Some(expected_end)
    {
        return Err(invalid("ZIP central directory outside install limits"));
    }
    reader.seek(SeekFrom::Start(0))?;
    Ok((count as usize, start, bytes))
}
fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_same_content_ignores_ctime_but_rejects_mtime_or_size_change() {
        let base = Fingerprint {
            dev: 1,
            ino: 2,
            len: 4096,
            mtime: (100, 5),
            ctime: (100, 5),
        };
        let ctime_only = Fingerprint {
            ctime: (200, 9),
            ..base
        };
        assert!(base.same_content(&ctime_only));
        assert!(!base.same_content(&Fingerprint {
            mtime: (101, 5),
            ..base
        }));
        assert!(!base.same_content(&Fingerprint { len: 4097, ..base }));
        assert!(!base.same_content(&Fingerprint { ino: 3, ..base }));
    }
}

#[test]
fn zip64_allows_single_disk_sentinels() {
    let mut b = vec![0u8; 46 + 56 + 20 + 22];
    b[46..50].copy_from_slice(b"PK\x06\x06");
    b[50] = 44;
    b[70] = 1;
    b[78] = 1;
    b[86] = 46;
    b[102..106].copy_from_slice(b"PK\x06\x07");
    b[110] = 46;
    b[118] = 1;
    b[122..126].copy_from_slice(b"PK\x05\x06");
    b[130..142].fill(255);
    let normal = directory(&mut std::io::Cursor::new(&b));
    b[126..130].fill(255);
    let sentinel = directory(&mut std::io::Cursor::new(&b));
    assert_eq!(normal.unwrap(), (1, 0, 46));
    assert_eq!(sentinel.unwrap(), (1, 0, 46));
}
