//! Portable, independently verifiable save packs. See docs/save-management/PACK.md.
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::unix::fs::OpenOptionsExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;

const SINGLE: &[u8; 8] = b"MALTSAV1";
const LIBRARY: &[u8; 8] = b"MALTBAK1";
const FOOT: &[u8; 8] = b"MALTIDX1";
const FOOT_LEN: u64 = 48;
const INDEX_LIMIT: u64 = 4 << 20;
const MANIFEST_LIMIT: u64 = 8 << 20;
const MEMBER_LIMIT: u64 = (1 << 30) + MANIFEST_LIMIT + 8;
const MAX_ARCHIVE: u64 = 64 << 30;
const GAMES: usize = 4096;
const VERSIONS: usize = 256;
const ENTRIES: usize = 10000;

type Result<T> = io::Result<T>;
fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}
fn require(ok: bool, msg: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(bad(msg)) }
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn read_len(r: &mut impl Read) -> Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn exact_bytes(r: &mut impl Read, n: u64, limit: u64) -> Result<Vec<u8>> {
    require(n <= limit, "metadata limit exceeded")?;
    let mut bytes = vec![0; n as usize];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn safe_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn safe_id(s: &str) -> bool {
    crate::is_id(s)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VersionInfo {
    pub snapshot_id: String,
    pub created_at: i64,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GameInfo {
    /// Save set identity; titles and platform bindings are never lookup keys.
    pub game_id: String,
    pub title: String,
    pub identity: crate::GameIdentity,
    pub versions: Vec<VersionInfo>,
    pub offset: u64,
    pub compressed_bytes: u64,
    pub raw_bytes: u64,
    pub sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u32,
    required: Vec<String>,
    games: Vec<GameInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<crate::batch::Batch>,
}

pub struct PackReader {
    file: File,
    index: Index,
    library: bool,
    fingerprint: String,
}
impl PackReader {
    /// Reads only header, footer and checksummed index; never inflates a game.
    pub fn open(path: &Path) -> Result<Self> {
        Self::from_file(
            File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?,
        )
    }
    fn from_file(mut file: File) -> Result<Self> {
        require(file.metadata()?.is_file(), "not a regular archive")?;
        let len = file.metadata()?.len();
        require((56..=MAX_ARCHIVE).contains(&len), "invalid archive size")?;
        let mut magic = [0; 8];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut magic)?;
        require(
            &magic == SINGLE || &magic == LIBRARY,
            "unsupported save pack",
        )?;
        file.seek(SeekFrom::End(-(FOOT_LEN as i64)))?;
        let index_len = read_len(&mut file)?;
        let mut hash = [0; 32];
        file.read_exact(&mut hash)?;
        let mut footer = [0; 8];
        file.read_exact(&mut footer)?;
        require(
            &footer == FOOT && index_len <= INDEX_LIMIT && index_len <= len - 56,
            "invalid index footer",
        )?;
        let index_at = len - FOOT_LEN - index_len;
        file.seek(SeekFrom::Start(index_at))?;
        let bytes = exact_bytes(&mut file, index_len, INDEX_LIMIT)?;
        require(Sha256::digest(&bytes)[..] == hash, "index digest mismatch")?;
        let index: Index = serde_json::from_slice(&bytes)?;
        require(
            index.version == 1 && index.required.is_empty(),
            "unsupported required feature or version",
        )?;
        require(
            !index.games.is_empty()
                && index.games.len() <= GAMES
                && (&magic == LIBRARY || index.games.len() == 1),
            "invalid number of games",
        )?;
        let mut ids = BTreeSet::new();
        let mut version_ids = BTreeSet::new();
        let mut next = 8u64;
        let mut total_raw = 0u64;
        for g in &index.games {
            portable_game(&g.identity)?;
            require(
                g.identity.set_id == g.game_id
                    && safe_id(&g.identity.install_id)
                    && g.identity.title == g.title,
                "invalid index identity",
            )?;
            require(
                safe_id(&g.game_id) && meta_text(&g.title) && ids.insert(&g.game_id),
                "invalid or repeated game",
            )?;
            require(
                !g.versions.is_empty() && g.versions.len() <= VERSIONS,
                "invalid version inventory",
            )?;
            for v in &g.versions {
                require(
                    safe_id(&v.snapshot_id)
                        && matches!(
                            v.reason.as_str(),
                            "manual" | "legacy-manual" | "exit" | "legacy-exit" | "safety"
                        )
                        && version_ids.insert(&v.snapshot_id),
                    "invalid or repeated version",
                )?;
            }
            require(
                g.offset == next
                    && (1..=MEMBER_LIMIT + 2 * 1024 * 1024).contains(&g.compressed_bytes)
                    && (8..=MEMBER_LIMIT).contains(&g.raw_bytes)
                    && valid_hash(&g.sha256),
                "invalid member extent",
            )?;
            next = next
                .checked_add(g.compressed_bytes)
                .ok_or_else(|| bad("extent overflow"))?;
            total_raw = total_raw
                .checked_add(g.raw_bytes)
                .ok_or_else(|| bad("raw size overflow"))?;
            require(
                next <= index_at && total_raw <= MAX_ARCHIVE,
                "archive exceeds limits",
            )?;
        }
        require(next == index_at, "unindexed bytes")?;
        if let Some(b) = &index.batch {
            require(&magic == LIBRARY, "batch requires library pack")?;
            validate_batch(b, &index.games)?;
        }
        Ok(Self {
            file,
            index,
            library: &magic == LIBRARY,
            fingerprint: format!("{:x}", Sha256::digest(&bytes)),
        })
    }
    pub fn index(&self) -> &[GameInfo] {
        &self.index.games
    }
    pub fn is_library(&self) -> bool {
        self.library
    }
    pub fn batch(&self) -> Option<&crate::batch::Batch> {
        self.index.batch.as_ref()
    }
    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }
    fn member(&self, id: &str) -> Result<GameInfo> {
        self.index
            .games
            .iter()
            .find(|x| x.game_id == id)
            .cloned()
            .ok_or_else(|| bad("game not in pack"))
    }
    /// Rebuild a self-contained .maltsave without reading any other member.
    pub fn extract(&mut self, id: &str, path: &Path) -> Result<()> {
        let mut g = self.member(id)?;
        publish(path, false, None, |out| {
            self.file.seek(SeekFrom::Start(g.offset))?;
            let n = io::copy(&mut (&mut self.file).take(g.compressed_bytes), out)?;
            require(n == g.compressed_bytes, "short member")?;
            g.offset = 8;
            Ok(vec![g])
        })
    }
}

fn write_footer(
    out: &mut File,
    games: Vec<GameInfo>,
    batch: Option<crate::batch::Batch>,
) -> Result<()> {
    let bytes = serde_json::to_vec(&Index {
        version: 1,
        required: vec![],
        games,
        batch,
    })?;
    require(bytes.len() as u64 <= INDEX_LIMIT, "index too large")?;
    out.write_all(&bytes)?;
    out.write_all(&(bytes.len() as u64).to_le_bytes())?;
    out.write_all(&Sha256::digest(&bytes))?;
    out.write_all(FOOT)?;
    out.sync_all()
}
fn publish(
    path: &Path,
    library: bool,
    batch: Option<crate::batch::Batch>,
    write_members: impl FnOnce(&mut File) -> Result<Vec<GameInfo>>,
) -> Result<()> {
    let dir = path
        .parent()
        .filter(|x| !x.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = NamedTempFile::new_in(dir)?;
    let out = stage.as_file_mut();
    out.write_all(if library { LIBRARY } else { SINGLE })?;
    let games = write_members(out)?;
    write_footer(out, games, batch)?;
    let mut verified = PackReader::from_file(stage.reopen()?)?;
    for info in verified.index.games.clone() {
        verified.verify(&info, |_, _, _| Ok(()))?;
    }
    stage.persist_noclobber(path).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()
}

struct HashRead<R> {
    inner: R,
    hash: Sha256,
    count: u64,
}
impl<R: Read> Read for HashRead<R> {
    fn read(&mut self, b: &mut [u8]) -> Result<usize> {
        let n = self.inner.read(b)?;
        self.hash.update(&b[..n]);
        self.count += n as u64;
        Ok(n)
    }
}

use crate::{Repository, Snapshot, Trigger};

#[derive(Clone, Debug)]
pub struct GameSelection {
    pub game_id: String,
    pub snapshot_ids: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Preflight {
    pub missing: Vec<String>,
    pub estimated_bytes: u64,
    pub games: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    version: u32,
    required: Vec<String>,
    snapshots: Vec<Snapshot>,
}
type Objects = BTreeMap<String, u64>;
fn preview(s: &Snapshot) -> VersionInfo {
    VersionInfo {
        snapshot_id: s.id.clone(),
        created_at: s.created_ms,
        reason: match s.trigger {
            Trigger::Manual => "manual",
            Trigger::Exit => "exit",
            Trigger::Safety => "safety",
            Trigger::LegacyManual => "legacy-manual",
            Trigger::LegacyExit => "legacy-exit",
        }
        .into(),
    }
}
// Forbid aliases at *every prefix*, even when the producer omitted explicit
// directory entries. All keys are scoped to their logical location UUID.
fn path_parts(p: &str) -> Result<Vec<&str>> {
    require(p.len() <= 4096, "path too long")?;
    if p.is_empty() {
        return Ok(vec![]);
    }
    let parts: Vec<_> = p.split('/').collect();
    require(parts.len() <= 64, "path too deep")?;
    for c in &parts {
        require(
            c.len() <= 255
                && !c.is_empty()
                && *c != "."
                && *c != ".."
                && !c.ends_with([' ', '.'])
                && !c.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !c.chars().any(char::is_control),
            "non-portable path",
        )?;
        let stem = c.split('.').next().unwrap_or_default().to_ascii_uppercase();
        require(
            !matches!(
                stem.as_str(),
                "CON" | "NUL" | "PRN" | "AUX" | "CLOCK$" | "CONIN$" | "CONOUT$"
            ) && !["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|n| {
                    matches!(
                        n,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            }),
            "reserved device name",
        )?;
    }
    Ok(parts)
}
fn meta_text(s: &str) -> bool {
    safe_text(s, 512)
        && !s.starts_with(['/', '~', '\\'])
        && !s.contains('\\')
        && !s.as_bytes().get(1..3).is_some_and(|x| x == b":/")
        && !s.contains("://")
}
fn validate_portable(s: &Snapshot) -> Result<()> {
    s.validate()?;
    portable_game(&s.game)?;
    for l in &s.locations {
        path_parts(&l.relative)?;
    }
    let mut expanded = 0u64;
    for e in &s.entries {
        path_parts(&e.path)?;
        expanded = expanded
            .checked_add(e.size)
            .ok_or_else(|| bad("snapshot size overflow"))?;
        require(expanded <= 1 << 30, "logical snapshot exceeds 1 GiB")?;
    }
    Ok(())
}
fn portable_game(g: &crate::GameIdentity) -> Result<()> {
    require(
        [g.title.as_str(), &g.backend, &g.source]
            .into_iter()
            .all(meta_text)
            && [
                &g.original_title,
                &g.developer,
                &g.steam_app_id,
                &g.container_label,
                &g.account,
            ]
            .into_iter()
            .flatten()
            .all(|v| meta_text(v))
            && g.bindings.len() <= 128
            && g.bindings.iter().all(|(k, v)| meta_text(k) && meta_text(v)),
        "non-portable identity metadata",
    )?;
    Ok(())
}
fn inventory(m: &Member, gid: &str) -> Result<Objects> {
    require(
        m.version == 1
            && m.required.is_empty()
            && !m.snapshots.is_empty()
            && m.snapshots.len() <= VERSIONS,
        "invalid member metadata",
    )?;
    let mut objects = Objects::new();
    let mut versions = BTreeSet::new();
    let mut entries = 0usize;
    let first = &m.snapshots[0].game;
    for s in &m.snapshots {
        validate_portable(s)?;
        require(
            s.game.set_id == gid
                && s.game.install_id == first.install_id
                && s.game.backend == first.backend
                && s.game.account == first.account
                && versions.insert(&s.id),
            "snapshot identity mismatch",
        )?;
        entries += s.entries.len();
        require(entries <= ENTRIES, "too many history entries")?;
        for e in &s.entries {
            if let Some(h) = &e.object {
                require(
                    valid_hash(h)
                        && e.size <= MEMBER_LIMIT
                        && objects
                            .insert(h.clone(), e.size)
                            .is_none_or(|n| n == e.size),
                    "inconsistent object declaration",
                )?;
            }
        }
    }
    Ok(objects)
}
fn raw_size(json_len: u64, o: &Objects) -> Result<u64> {
    let n = o
        .values()
        .try_fold(json_len + 8, |n, x| n.checked_add(*x))
        .ok_or_else(|| bad("raw size overflow"))?;
    require(
        json_len <= MANIFEST_LIMIT && n <= MEMBER_LIMIT && n - json_len - 8 <= 1 << 30,
        "member too large",
    )?;
    Ok(n)
}
fn load(repo: &Repository, sel: &GameSelection) -> Result<(Member, Objects)> {
    require(
        !sel.snapshot_ids.is_empty() && sel.snapshot_ids.len() <= VERSIONS,
        "select explicit versions",
    )?;
    let mut m = Member {
        version: 1,
        required: vec![],
        snapshots: vec![],
    };
    let mut budget = 0;
    for id in &sel.snapshot_ids {
        require(safe_id(id), "invalid version identifier")?;
        let s = repo.read_snapshot(id)?;
        budget += serde_json::to_vec(&s)?.len();
        require(budget <= MANIFEST_LIMIT as usize, "manifest too large")?;
        m.snapshots.push(s)
    }
    let objects = inventory(&m, &sel.game_id)?;
    Ok((m, objects))
}
/// Construct a single-version-per-game selection. Additional history requires
/// callers to explicitly append version IDs to the selection.
pub fn select(repo: &Repository, ids: &[String]) -> Result<Vec<GameSelection>> {
    let mut by_set = BTreeMap::<String, Vec<String>>::new();
    for id in ids {
        let s = repo.read_snapshot(id)?;
        by_set.entry(s.game.set_id).or_default().push(id.clone());
    }
    Ok(by_set
        .into_iter()
        .map(|(game_id, snapshot_ids)| GameSelection {
            game_id,
            snapshot_ids,
        })
        .collect())
}
/// Does not create a target or silently skip a missing snapshot/object.
pub fn preflight(sel: &[GameSelection], repo: &Repository) -> Result<Preflight> {
    require(!sel.is_empty() && sel.len() <= GAMES, "invalid selection")?;
    let mut report = Preflight {
        games: sel.len(),
        estimated_bytes: INDEX_LIMIT + 56,
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    for s in sel {
        require(seen.insert(&s.game_id), "duplicate game selection")?;
        require(
            !s.snapshot_ids.is_empty() && s.snapshot_ids.len() <= VERSIONS,
            "invalid version selection",
        )?;
        let mut available = GameSelection {
            game_id: s.game_id.clone(),
            snapshot_ids: vec![],
        };
        for id in &s.snapshot_ids {
            match repo.read_snapshot(id) {
                Err(e) => report.missing.push(format!("{id}: {e}")),
                Ok(_) => available.snapshot_ids.push(id.clone()),
            }
        }
        if available.snapshot_ids.is_empty() {
            continue;
        }
        let (m, objs) = load(repo, &available)?;
        let raw = raw_size(serde_json::to_vec(&m)?.len() as u64, &objs)?;
        // Conservative gzip bound for random data; final index usually much smaller.
        report.estimated_bytes += raw + raw / 100 + 1024;
        for (h, n) in objs {
            if let Err(e) = repo.verify_object(&h, n) {
                report.missing.push(format!("{h}: {e}"));
            }
        }
    }
    Ok(report)
}
fn write_member(repo: &Repository, out: &mut File, sel: &GameSelection) -> Result<GameInfo> {
    let (m, o) = load(repo, sel)?;
    let bytes = serde_json::to_vec(&m)?;
    let raw_bytes = raw_size(bytes.len() as u64, &o)?;
    let offset = out.stream_position()?;
    let mut zip = GzEncoder::new(&mut *out, Compression::new(3));
    zip.write_all(&(bytes.len() as u64).to_le_bytes())?;
    zip.write_all(&bytes)?;
    for (h, size) in o {
        let f = crate::scan::open_abs(&repo.object_path(&h)?, false)?;
        require(f.metadata()?.is_file(), "object is not regular")?;
        let mut r = HashRead {
            inner: f.take(size + 1),
            hash: Sha256::new(),
            count: 0,
        };
        io::copy(&mut r, &mut zip)?;
        require(
            r.count == size && format!("{:x}", r.hash.finalize()) == h,
            "source object changed",
        )?;
    }
    zip.finish()?;
    let end = out.stream_position()?;
    let compressed_bytes = end - offset;
    require(end <= MAX_ARCHIVE, "pack exceeds limit")?;
    out.seek(SeekFrom::Start(offset))?;
    let mut r = HashRead {
        inner: (&mut *out).take(compressed_bytes),
        hash: Sha256::new(),
        count: 0,
    };
    io::copy(&mut r, &mut io::sink())?;
    let sha256 = format!("{:x}", r.hash.finalize());
    Ok(GameInfo {
        game_id: sel.game_id.clone(),
        title: m.snapshots[0].game.title.clone(),
        identity: m.snapshots[0].game.clone(),
        versions: m.snapshots.iter().map(preview).collect(),
        offset,
        compressed_bytes,
        raw_bytes,
        sha256,
    })
}
pub fn export(path: &Path, sel: &[GameSelection], repo: &Repository) -> Result<()> {
    export_as(path, sel, repo, sel.len() != 1)
}
pub fn export_as(
    path: &Path,
    sel: &[GameSelection],
    repo: &Repository,
    library: bool,
) -> Result<()> {
    require(
        !sel.is_empty() && sel.len() <= GAMES && (library || sel.len() == 1),
        "invalid game selection",
    )?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    require(
        !dir.starts_with(repo.root()),
        "pack destination must be outside repository",
    )?;
    let _lock = repo.lock()?;
    publish(path, library, None, |out| {
        sel.iter().map(|s| write_member(repo, out, s)).collect()
    })
}

struct Verified {
    manifest: Member,
    objects: Objects,
}
impl PackReader {
    /// Validate bounded metadata before reading any objects. No temporary
    /// uncompressed member is written. A consumer may read each bounded object;
    /// any remainder is drained and hashed here.
    fn verify(
        &mut self,
        g: &GameInfo,
        mut visit: impl FnMut(&str, u64, &mut dyn Read) -> Result<()>,
    ) -> Result<Verified> {
        self.file.seek(SeekFrom::Start(g.offset))?;
        // The portable profile has no gzip filename, comment or extra fields:
        // even extracting an untrusted member must not propagate hidden paths.
        require(g.compressed_bytes >= 18, "short gzip member")?;
        let mut prefix = [0; 4];
        self.file.read_exact(&mut prefix)?;
        require(prefix == [0x1f, 0x8b, 8, 0], "unsupported gzip header")?;
        self.file.seek(SeekFrom::Start(g.offset))?;
        let limited = (&mut self.file).take(g.compressed_bytes);
        let hashed = HashRead {
            inner: limited,
            hash: Sha256::new(),
            count: 0,
        };
        let mut zip = GzDecoder::new(BufReader::new(hashed));
        let len = read_len(&mut zip)?;
        let bytes = exact_bytes(&mut zip, len, MANIFEST_LIMIT.min(g.raw_bytes - 8))?;
        let manifest: Member = serde_json::from_slice(&bytes)?;
        let objects = inventory(&manifest, &g.game_id)?;
        require(
            raw_size(len, &objects)? == g.raw_bytes
                && manifest.snapshots[0].game == g.identity
                && manifest
                    .snapshots
                    .iter()
                    .map(preview)
                    .eq(g.versions.iter().cloned()),
            "member does not match index",
        )?;
        for (hash, size) in &objects {
            let mut r = HashRead {
                inner: (&mut zip).take(*size),
                hash: Sha256::new(),
                count: 0,
            };
            visit(hash, *size, &mut r)?;
            io::copy(&mut r, &mut io::sink())?;
            require(
                r.count == *size && format!("{:x}", r.hash.finalize()) == *hash,
                "object digest mismatch",
            )?;
        }
        // Reading to EOS also validates the gzip CRC and length. Reject extra
        // output immediately, rather than processing it or buffering it on disk.
        require(zip.read(&mut [0; 1])? == 0, "actual inflated size mismatch")?;
        let mut buf = zip.into_inner();
        require(buf.fill_buf()?.is_empty(), "trailing compressed data")?;
        let h = buf.into_inner();
        require(
            h.count == g.compressed_bytes && format!("{:x}", h.hash.finalize()) == g.sha256,
            "member digest mismatch",
        )?;
        Ok(Verified { manifest, objects })
    }
    /// No game target or game installation parameter exists. Verify before
    /// acquiring a write lock or publishing any repository object/manifest.
    pub fn import(&mut self, id: &str, repo: &Repository) -> Result<Vec<String>> {
        let g = self.member(id)?;
        let v = self.verify(&g, |_, _, _| Ok(()))?;
        let guard = repo.lock()?;
        for s in &v.manifest.snapshots {
            match repo.read_snapshot(&s.id) {
                Ok(local) => require(&local == s, "snapshot UUID conflicts with local history")?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        // A copied set UUID from a different install cannot piggyback onto
        // that installation's history or become its latest snapshot.
        for existing in repo.list_snapshots()? {
            if existing.game.set_id == g.game_id {
                require(
                    existing.game.install_id == g.identity.install_id
                        && existing.game.backend == g.identity.backend
                        && existing.game.account == g.identity.account,
                    "save set UUID is already used by a different owner",
                )?;
            }
        }
        crate::identity::Registry::update(repo.root(), |registry| {
            for install in &registry.installations {
                for set in &install.sets {
                    if set.id == g.game_id {
                        require(
                            install.id == g.identity.install_id
                                && set.backend == g.identity.backend
                                && set.account == g.identity.account,
                            "registry save set owner mismatch",
                        )?;
                    }
                }
            }
            for s in &v.manifest.snapshots {
                registry.remember_import(&s.game, &s.locations)?;
            }
            registry.validate()?;
            // Replay into validated CAS objects instead of staging the entire
            // raw archive. Recheck all bytes and the outer digest: another
            // process could edit the source between the two passes. At worst
            // an interrupted replay leaves unreferenced, already verified CAS
            // objects. No new identity or snapshot is published before success.
            self.verify(&g, |h, size, source| {
                require(
                    v.objects.get(h) == Some(&size),
                    "archive changed during import",
                )?;
                guard.put_object(source, h, size)?;
                Ok(())
            })?;
            let mut ids = vec![];
            for s in &v.manifest.snapshots {
                guard.publish_snapshot(s)?;
                ids.push(s.id.clone());
            }
            Ok(ids)
        })
    }
}

/// The library snapshot, including skipped games and source identity at batch
/// time, survives export. A partial import does not register a false batch.
fn validate_batch(b: &crate::batch::Batch, games: &[GameInfo]) -> Result<()> {
    use crate::batch::Status::*;
    require(
        b.version == 1 && safe_id(&b.id) && b.items.len() <= GAMES,
        "invalid library metadata",
    )?;
    let mut seen = BTreeSet::new();
    let mut members = BTreeSet::new();
    for i in &b.items {
        portable_game(&i.game)?;
        require(
            safe_id(&i.game.install_id) && safe_id(&i.game.set_id) && seen.insert(&i.game.set_id),
            "invalid library identity",
        )?;
        match (&i.status, &i.snapshot_id, i.snapshot_ms, &i.reason) {
            (Captured | Unchanged, Some(id), Some(time), None)
            | (Previous, Some(id), Some(time), Some(_)) => {
                let g = games
                    .iter()
                    .find(|g| g.game_id == i.game.set_id)
                    .ok_or_else(|| bad("missing library member"))?;
                require(
                    g.identity.install_id == i.game.install_id
                        && g.versions
                            .iter()
                            .any(|v| v.snapshot_id == *id && v.created_at == time),
                    "library reference mismatch",
                )?;
                members.insert(&i.game.set_id);
            }
            (Skipped | Failed, None, None, Some(_)) => (),
            _ => return Err(bad("inconsistent library inventory")),
        }
    }
    require(members.len() == games.len(), "unreferenced library member")
}
pub fn batch_selection(b: &crate::batch::Batch) -> Vec<GameSelection> {
    b.items
        .iter()
        .filter_map(|i| {
            Some(GameSelection {
                game_id: i.game.set_id.clone(),
                snapshot_ids: vec![i.snapshot_id.clone()?],
            })
        })
        .collect()
}
pub fn export_batch(path: &Path, b: &crate::batch::Batch, repo: &Repository) -> Result<()> {
    let sel = batch_selection(b);
    require(!sel.is_empty(), "no available games in batch")?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    require(
        !dir.starts_with(repo.root()),
        "pack destination must be outside repository",
    )?;
    let _lock = repo.lock()?;
    publish(path, true, Some(b.clone()), |out| {
        sel.iter().map(|s| write_member(repo, out, s)).collect()
    })
}
