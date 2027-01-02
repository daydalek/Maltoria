//! Explicit, append-only remote backup. None of these operations restores a live save.
use crate::batch::{self, Batch};
use crate::{Repository, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use url::Url;
use uuid::Uuid;

pub mod cloud;
mod blocks;
use blocks::{Block, PackCache, Part};
mod cache;
pub use cache::clear_metadata_cache;
mod guided;
pub(crate) use guided::matches_game;
pub use guided::StagedBackup;
mod google_drive;
mod http;
mod onedrive;

const CHUNK: usize = 4 * 1024 * 1024;
const META: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 100_000;
const MAX_GAMES: usize = 2048;
const MAX_REFERENCES: usize = 1_000_000;
const MAX_OBJECT: u64 = 16 << 30;
const MAX_TOTAL: u64 = 128 << 30;
const NS: &str = "maltoria-remote-v1";
fn bad(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn check_cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "remote backup cancelled",
        ))
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishStage {
    Preparing,
    Uploading,
    Finalizing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishProgress {
    pub stage: PublishStage,
    pub games_done: usize,
    pub games_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current_game: Option<String>,
}
fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn hash_ok(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn civil_ms(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32, milli: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || d == 0 || d > 31 || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146097 + doe as i64 - 719468;
    Some((((days * 24 + i64::from(hh)) * 60 + i64::from(mm)) * 60 + i64::from(ss)) * 1000
        + i64::from(milli))
}

pub(super) fn parse_created_ms(value: &str) -> Option<i64> {
    parse_rfc3339_ms(value).or_else(|| parse_http_date_ms(value))
}

fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    let (date, rest) = value.split_once('T').or_else(|| value.split_once('t'))?;
    let mut parts = date.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let (time, offset_ms) = if let Some(t) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z')) {
        (t, 0i64)
    } else {
        let tz_pos = rest.rfind(['+', '-'])?;
        let (t, tz) = rest.split_at(tz_pos);
        let sign = if tz.starts_with('+') { 1i64 } else { -1i64 };
        let (oh, om) = tz[1..].split_once(':')?;
        if oh.len() != 2 || om.len() != 2 {
            return None;
        }
        let oh: u32 = oh.parse().ok()?;
        let om: u32 = om.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        (t, sign * (i64::from(oh) * 60 + i64::from(om)) * 60 * 1000)
    };
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':');
    let hh: u32 = t.next()?.parse().ok()?;
    let mm: u32 = t.next()?.parse().ok()?;
    let ss: u32 = t.next()?.parse().ok()?;
    if t.next().is_some() {
        return None;
    }
    let mut milli = 0u32;
    for (i, c) in frac.chars().take(3).enumerate() {
        milli += c.to_digit(10)? * 10u32.pow(2 - i as u32);
    }
    civil_ms(y, m, d, hh, mm, ss, milli)?.checked_sub(offset_ms)
}

fn parse_http_date_ms(value: &str) -> Option<i64> {
    // IMF-fixdate: "Wed, 21 Oct 2015 07:28:00 GMT"
    let rest = value.split_once(", ")?.1;
    let mut parts = rest.split_ascii_whitespace();
    let d: u32 = parts.next()?.parse().ok()?;
    let month = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let y: i32 = parts.next()?.parse().ok()?;
    let mut t = parts.next()?.split(':');
    let hh: u32 = t.next()?.parse().ok()?;
    let mm: u32 = t.next()?.parse().ok()?;
    let ss: u32 = t.next()?.parse().ok()?;
    if parts.next()? != "GMT" || parts.next().is_some() || t.next().is_some() {
        return None;
    }
    civil_ms(y, month, d, hh, mm, ss, 0)
}

fn unknown_created_ms() -> i64 {
    i64::MAX
}
fn id_ok(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|x| x.get_version_num() == 4 && x.to_string() == s)
}
fn bounded(r: impl Read, n: usize) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    r.take(n as u64 + 1).read_to_end(&mut v)?;
    if v.len() > n {
        Err(bad("remote item exceeds size limit"))
    } else {
        Ok(v)
    }
}
fn json<T: Serialize>(v: &T) -> io::Result<Vec<u8>> {
    let b = serde_json::to_vec(v)?;
    if b.len() > META {
        Err(bad("metadata exceeds limit"))
    } else {
        Ok(b)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Version {
    format: u32,
    pub created_ms: i64,
    pub device: String,
    pub digest: String,
}
impl Version {
    fn name(&self) -> io::Result<String> {
        if !id_ok(&self.device) || !hash_ok(&self.digest) {
            return Err(bad("invalid remote receipt"));
        }
        // Older readers ignore the non-numeric prefix instead of trying to
        // restore an unsupported manifest. Both generations share data keys.
        let prefix = match self.format {
            3 => "v3_",
            2 => "v2_",
            _ => "",
        };
        Ok(format!("{prefix}{}_{}_{}", self.created_ms, self.device, self.digest))
    }
    fn parse(s: &str) -> Option<Self> {
        let (format, body) = if let Some(body) = s.strip_prefix("v3_") {
            (3, body)
        } else if let Some(body) = s.strip_prefix("v2_") {
            (2, body)
        } else {
            (1, s)
        };
        let (t, rest) = body.split_once('_')?;
        let (a, b) = rest.split_once('_')?;
        let v = Self {
            format,
            created_ms: t.parse().ok()?,
            device: a.into(),
            digest: b.into(),
        };
        (v.name().ok()? == s).then_some(v)
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LibraryRecord {
    version: u32,
    device: String,
    games: Vec<RemoteGame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<Batch>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteGame {
    digest: String,
    // V2 lets a launch rule out unrelated games before fetching manifests.
    // Matching candidates still require a full, verified game record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<crate::GameIdentity>,
    pub title: String,
    pub snapshot_id: String,
    pub created_ms: i64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GameRecord {
    version: u32,
    snapshot: Snapshot,
    objects: BTreeMap<String, Vec<Block>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteUsage {
    pub history: usize,
    pub games: usize,
    pub data_objects: usize,
    pub data_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcPreview {
    pub reclaim_objects: Vec<String>,
    pub reclaim_bytes: u64,
    pub withheld_recent: usize,
}

pub(super) struct RemoteObject {
    key: String,
    size: u64,
    created_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferStats {
    /// Bytes newly published, including game and history manifests.
    pub added: u64,
    /// Uncompressed save bytes served by blocks already present.
    pub reused: u64,
}

pub struct Remote {
    inner: Transport,
}
enum Transport {
    Folder(Folder),
    Dav(Dav),
    Google(google_drive::GoogleDrive),
    OneDrive(onedrive::OneDrive),
}
impl Remote {
    /// Connect only to a provider's app-owned backup namespace. This API never restores live saves.
    pub fn cloud(session: cloud::Session, bytes_per_second: Option<u64>) -> io::Result<Self> {
        if bytes_per_second == Some(0) {
            return Err(bad("invalid cloud rate limit"));
        }
        let inner = match session.provider() {
            cloud::Provider::GoogleDrive => {
                Transport::Google(google_drive::GoogleDrive::new(session, bytes_per_second)?)
            }
            cloud::Provider::OneDrive => {
                Transport::OneDrive(onedrive::OneDrive::new(session, bytes_per_second)?)
            }
        };
        Ok(Self { inner })
    }

    /// The destination must already exist; opening or listing does not create anything.
    pub fn folder(existing: &Path) -> io::Result<Self> {
        Ok(Self {
            inner: Transport::Folder(Folder::open(existing)?),
        })
    }
    /// No URL credentials, redirects, ambient netrc, or persisted password. A rate of None
    /// leaves curl unthrottled. Basic auth is sent only over validated TLS.
    pub fn webdav(
        endpoint: &str,
        credentials: Option<(String, String)>,
        bytes_per_second: Option<u64>,
    ) -> io::Result<Self> {
        Self::dav(endpoint, credentials, bytes_per_second, false)
    }
    fn dav(
        endpoint: &str,
        credentials: Option<(String, String)>,
        rate: Option<u64>,
        fixture: bool,
    ) -> io::Result<Self> {
        let mut url = Url::parse(endpoint).map_err(|_| bad("invalid WebDAV collection URL"))?;
        if (url.scheme() != "https"
            && !(fixture && url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || endpoint.chars().any(char::is_control)
            || rate == Some(0)
            || credentials.as_ref().is_some_and(|(u, p)| {
                u.is_empty()
                    || u.contains(':')
                    || u.len() + p.len() > 4096
                    || u.chars().chain(p.chars()).any(char::is_control)
            })
        {
            return Err(bad("unsupported WebDAV endpoint or credentials"));
        }
        if !url.path().ends_with('/') {
            url.path_segments_mut()
                .map_err(|_| bad("invalid collection"))?
                .push("");
        }
        let root = url
            .join(&format!("{NS}/"))
            .map_err(|_| bad("invalid remote path"))?;
        Ok(Self {
            inner: Transport::Dav(Dav {
                http: http::Client::new(url.scheme() == "https"),
                root,
                credentials,
                rate,
                ready: std::sync::atomic::AtomicBool::new(false),
                prefetched: std::sync::atomic::AtomicBool::new(false),
                known: std::sync::Mutex::new(BTreeSet::new()),
            }),
        })
    }
    fn init(&self) -> io::Result<()> {
        match &self.inner {
            Transport::Folder(f) => {
                f.bucket("data", true)?;
                f.bucket("history", true)?;
                Ok(())
            }
            Transport::Dav(d) => d.init(),
            Transport::Google(d) => d.init(),
            Transport::OneDrive(d) => d.init(),
        }
    }
    fn get(&self, bucket: &str, key: &str, cap: usize) -> io::Result<Option<Vec<u8>>> {
        match &self.inner {
            Transport::Folder(f) => f.get(bucket, key, cap),
            Transport::Dav(d) => {
                let found = d.get(bucket, key, cap)?;
                if found.is_some() {
                    d.remember(bucket, key);
                }
                Ok(found)
            }
            Transport::Google(d) => d.get(bucket, key, cap),
            Transport::OneDrive(d) => d.get(bucket, key, cap),
        }
    }
    fn put(&self, bucket: &str, key: &str, b: &[u8]) -> io::Result<u64> {
        let exists = match (&self.inner, bucket) {
            (Transport::Google(d), "data") => d.contains_block(key, b)?,
            (Transport::OneDrive(d), "data") => d.contains_block(key, b)?,
            (Transport::Dav(d), _) if !d.known(bucket, key) => false,
            _ => match self.get(bucket, key, b.len())? {
                Some(found) if found != b => return Err(bad("immutable remote key collision")),
                Some(_) => true,
                None => false,
            },
        };
        if exists { return Ok(0); }
        match &self.inner {
            Transport::Folder(f) => f.put(bucket, key, b)?,
            Transport::Dav(d) => {
                // Staging already verified the uploaded bytes. A successful
                // MOVE commits those bytes; only a concurrent winner needs a
                // final GET of the published name.
                let status = d.put(bucket, key, b)?;
                if status == 412 {
                    if self.get(bucket, key, b.len())?.as_deref() != Some(b) {
                        return Err(bad("remote readback mismatch"));
                    }
                    d.remember(bucket, key);
                    return Ok(0);
                }
                d.remember(bucket, key);
                return Ok(b.len() as u64);
            }
            // Drive verifies both its pinned ID and all logical replicas.
            Transport::Google(d) => return d.put(bucket, key, b).map(|_| b.len() as u64),
            Transport::OneDrive(d) => d.put(bucket, key, b)?,
        }
        if self.get(bucket, key, b.len())?.as_deref() != Some(b) {
            return Err(bad("remote readback mismatch"));
        }
        Ok(b.len() as u64)
    }
    fn flush_chunks(
        &self,
        chunks: &mut Vec<(String, Vec<u8>, u64)>,
        cancel: &AtomicBool,
        report: &mut impl FnMut(u64, u64),
    ) -> io::Result<()> {
        check_cancelled(cancel)?;
        if chunks.len() <= 1 {
            if let Some((key, data, logical)) = chunks.pop() {
                report(logical, self.put("data", &key, &data)?);
            }
            return Ok(());
        }
        // Only the coordinator touches UI progress. Join all in-flight writes
        // before returning an error or publishing the game's manifest.
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            for (key, data, logical) in chunks.drain(..) {
                let tx = tx.clone();
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    let result = check_cancelled(cancel).and_then(|_| self.put("data", &key, &data));
                    let _ = tx.send(result.map(|written| (logical, written)));
                })?;
            }
            drop(tx);
            for result in rx {
                let (logical, written) = result?;
                report(logical, written);
                check_cancelled(cancel)?;
            }
            Ok(())
        })
    }
    fn fetch(&self, bucket: &str, key: &str, hash: &str, cap: usize) -> io::Result<Vec<u8>> {
        let b = self
            .get(bucket, key, cap)?
            .ok_or_else(|| bad("missing remote item"))?;
        if sha(&b) != hash {
            return Err(bad("remote digest mismatch"));
        }
        Ok(b)
    }
    pub fn usage(&self) -> io::Result<RemoteUsage> {
        self.usage_with(None)
    }

    pub fn usage_cached(&self, repo: &Repository) -> io::Result<RemoteUsage> {
        self.usage_with(Some(repo))
    }

    fn usage_with(&self, repo: Option<&Repository>) -> io::Result<RemoteUsage> {
        let history = self.versions()?;
        let data = self.list_data()?;
        let mut games = BTreeSet::new();
        for version in &history {
            for game in self.load_history(version, repo)?.games {
                games.insert(game.title);
            }
        }
        Ok(RemoteUsage {
            history: history.len(),
            games: games.len(),
            data_objects: data.len(),
            data_bytes: data.iter().map(|o| o.size).sum(),
        })
    }

    pub fn preview_gc(&self, keep: &[Version]) -> io::Result<GcPreview> {
        self.preview_gc_at(keep, crate::now_ms(), 24 * 60 * 60 * 1000, None)
    }

    pub fn preview_gc_cached(&self, repo: &Repository, keep: &[Version]) -> io::Result<GcPreview> {
        self.preview_gc_at(keep, crate::now_ms(), 24 * 60 * 60 * 1000, Some(repo))
    }

    fn preview_gc_at(
        &self,
        keep: &[Version],
        now: i64,
        grace_ms: i64,
        repo: Option<&Repository>,
    ) -> io::Result<GcPreview> {
        let keep: BTreeSet<_> = keep.iter().map(|v| v.digest.clone()).collect();
        let mut reachable = BTreeSet::new();
        for version in self.versions()? {
            if !keep.contains(&version.digest) {
                continue;
            }
            let lib = self.load_history(&version, repo)?;
            for game in lib.games {
                reachable.insert(game.digest.clone());
                let rec = self.load_record(&version, &game, repo)?;
                for blocks in rec.objects.values() {
                    for block in blocks {
                        reachable.insert(block.key().to_owned());
                    }
                }
            }
        }
        let cutoff = now.saturating_sub(grace_ms);
        let mut reclaim = Vec::new();
        let mut bytes = 0u64;
        let mut withheld = 0usize;
        for object in self.list_data()? {
            if reachable.contains(&object.key) {
                continue;
            }
            if object.created_ms >= cutoff {
                withheld += 1;
                continue;
            }
            bytes = bytes.saturating_add(object.size);
            reclaim.push(object.key);
        }
        Ok(GcPreview {
            reclaim_objects: reclaim,
            reclaim_bytes: bytes,
            withheld_recent: withheld,
        })
    }

    pub fn delete_history(&self, remove: &[Version]) -> io::Result<()> {
        for version in remove {
            self.delete_object("history", &version.name()?)?;
        }
        Ok(())
    }

    pub fn reclaim_gc(&self, preview: &GcPreview) -> io::Result<()> {
        self.reclaim_gc_with(preview, None)
    }

    pub fn reclaim_gc_cached(&self, repo: &Repository, preview: &GcPreview) -> io::Result<()> {
        self.reclaim_gc_with(preview, Some(repo))
    }

    fn reclaim_gc_with(&self, preview: &GcPreview, repo: Option<&Repository>) -> io::Result<()> {
        let fresh = self.preview_gc_at(&self.versions()?, crate::now_ms(), 24 * 60 * 60 * 1000, repo)?;
        for key in &preview.reclaim_objects {
            if fresh.reclaim_objects.iter().any(|candidate| candidate == key) {
                self.delete_object("data", key)?;
            }
        }
        Ok(())
    }

    pub fn apply_gc(&self, remove: &[Version], preview: &GcPreview) -> io::Result<()> {
        self.delete_history(remove)?;
        self.reclaim_gc(preview)
    }

    fn list_data(&self) -> io::Result<Vec<RemoteObject>> {
        match &self.inner {
            Transport::Folder(f) => f.list_bucket("data"),
            Transport::Dav(d) => d.list_bucket("data"),
            Transport::Google(d) => d.list_bucket("data"),
            Transport::OneDrive(d) => d.list_bucket("data"),
        }
    }

    fn delete_object(&self, bucket: &str, key: &str) -> io::Result<()> {
        match &self.inner {
            Transport::Folder(f) => f.delete(bucket, key),
            Transport::Dav(d) => d.delete(bucket, key),
            Transport::Google(d) => d.delete(bucket, key),
            Transport::OneDrive(d) => d.delete(bucket, key),
        }
    }

    pub fn versions(&self) -> io::Result<Vec<Version>> {
        let mut v = match &self.inner {
            Transport::Folder(f) => f.versions()?,
            Transport::Dav(d) => d.versions()?,
            Transport::Google(d) => d.versions()?,
            Transport::OneDrive(d) => d.versions()?,
        };
        v.sort_by(|a, b| {
            b.created_ms
                .cmp(&a.created_ms)
                .then_with(|| a.device.cmp(&b.device))
                .then_with(|| a.digest.cmp(&b.digest))
        });
        v.dedup();
        Ok(v)
    }
    pub fn distinct(&self, repo: &Repository) -> io::Result<()> {
        if let Transport::Folder(f) = &self.inner {
            f.verify_binding()?;
            let path = fs::canonicalize(repo.root())?;
            if crate::restore::overlap_or_uncertain(&f.path, &path) {
                return Err(bad(
                    "cannot verify separation of the repository and external folder",
                ));
            }
            let registry = crate::identity::Registry::read(repo.root())?;
            for installation in &registry.installations {
                let protected = installation
                    .sets
                    .iter()
                    .flat_map(|s| s.locations.iter().chain(s.retired.iter()))
                    .flat_map(|l| {
                        l.physical
                            .as_deref()
                            .into_iter()
                            .chain(l.selected.as_deref())
                    })
                    .chain(
                        installation
                            .sets
                            .iter()
                            .filter_map(|s| s.scope_path.as_deref()),
                    )
                    .chain(installation.key.iter().map(|k| Path::new(&k.container)))
                    .chain(installation.executable.iter().filter_map(|p| p.parent()));
                for p in protected {
                    if p.is_absolute() && crate::restore::overlap_or_uncertain(&f.path, p) {
                        return Err(bad(
                            "cannot verify separation of the external folder from a known game, container or save directory",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
    /// Verifies and pins local objects under a short repository lock, then
    /// releases the lock before performing remote network I/O so an in-flight
    /// or failed upload never blocks local save operations.
    /// Retrying the same selection from the same device yields the same receipt.
    pub fn publish(&self, repo: &Repository, device: &str, ids: &[String]) -> io::Result<Version> {
        self.publish_selected(
            repo,
            device,
            ids,
            None,
            None,
            &AtomicBool::new(false),
            &mut |_| {},
        ).map(|(version, _)| version)
    }
    pub fn publish_batch(
        &self,
        repo: &Repository,
        device: &str,
        batch_id: &str,
    ) -> io::Result<Version> {
        self.publish_selected(
            repo,
            device,
            &[],
            Some(batch_id),
            None,
            &AtomicBool::new(false),
            &mut |_| {},
        ).map(|(version, _)| version)
    }
    pub fn publish_with_progress(
        &self,
        repo: &Repository,
        device: &str,
        ids: &[String],
        cancel: &AtomicBool,
        mut progress: impl FnMut(PublishProgress),
    ) -> io::Result<Version> {
        self.publish_selected(repo, device, ids, None, None, cancel, &mut progress)
            .map(|(version, _)| version)
    }
    pub fn publish_batch_with_progress(
        &self,
        repo: &Repository,
        device: &str,
        batch_id: &str,
        cancel: &AtomicBool,
        mut progress: impl FnMut(PublishProgress),
    ) -> io::Result<Version> {
        self.publish_selected(repo, device, &[], Some(batch_id), None, cancel, &mut progress)
            .map(|(version, _)| version)
    }
    #[cfg(test)]
    pub(super) fn publish_legacy(
        &self,
        repo: &Repository,
        device: &str,
        ids: &[String],
    ) -> io::Result<Version> {
        self.publish_selected_format(repo, device, ids, None, None, true, &AtomicBool::new(false), &mut |_| {})
            .map(|(version, _)| version)
    }
    fn publish_selected(
        &self,
        repo: &Repository,
        device: &str,
        ids: &[String],
        batch_id: Option<&str>,
        staged: Option<&StagedBackup>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(PublishProgress),
    ) -> io::Result<(Version, TransferStats)> {
        self.publish_selected_format(repo, device, ids, batch_id, staged, false, cancel, progress)
    }
    fn publish_selected_format(
        &self,
        repo: &Repository,
        device: &str,
        ids: &[String],
        batch_id: Option<&str>,
        staged: Option<&StagedBackup>,
        legacy: bool,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(PublishProgress),
    ) -> io::Result<(Version, TransferStats)> {
        enum ObjectData {
            Bytes(Vec<u8>),
            File(File),
            Path(PathBuf),
        }
        struct PreparedObject {
            size: u64,
            chunks: Vec<Part>,
            data: ObjectData,
        }
        struct PreparedGame {
            snapshot: Snapshot,
            object_hashes: Vec<String>,
        }
        const INLINE_CAP: u64 = 256 * 1024;
        const INLINE_BUDGET: u64 = 32 * 1024 * 1024;
        const MAX_PINNED_FDS: usize = 128;

        check_cancelled(cancel)?;
        self.distinct(repo)?;
        if !id_ok(device) || ids.len() > MAX_GAMES {
            return Err(bad("invalid remote selection"));
        }

        // Phase 1: hold repository lock only while reading and verifying local snapshots/objects.
        // New publications always use protocol 3. Protocol 1 remains readable
        // and is emitted only by the legacy test helper.
        let incremental = !legacy;
        let format = if legacy { 1 } else { 3 };
        let (prepared_games, mut known, total, duplicate_bytes, batch) = {
            let _guard = repo.lock()?;
            let batch = if let Some(id) = batch_id {
                if !id_ok(id) {
                    return Err(bad("invalid batch ID"));
                }
                let b: Batch =
                    batch::read_record(&repo.root().join("library").join(format!("{id}.json")))?;
                if b.id != id || b.items.len() > MAX_GAMES {
                    return Err(bad("invalid selected batch"));
                }
                for i in &b.items {
                    identity_privacy(&i.game)?;
                }
                batch::validate(repo, &b)?;
                Some(b)
            } else {
                None
            };
            let ids: BTreeSet<_> = match &batch {
                Some(b) => b
                    .items
                    .iter()
                    .filter_map(|i| i.snapshot_id.as_ref())
                    .collect(),
                None => ids.iter().collect(),
            };
            if ids.is_empty() {
                return Err(bad("no backed-up games in selection"));
            }
            progress(PublishProgress {
                stage: PublishStage::Preparing,
                games_done: 0,
                games_total: ids.len(),
                bytes_done: 0,
                bytes_total: 0,
                current_game: None,
            });
            let mut prepared_games = Vec::new();
            let mut known = BTreeMap::<String, PreparedObject>::new();
            let mut total = 0u64;
            let mut duplicate_bytes = 0u64;
            let mut references = 0usize;
            let mut inline_used = 0u64;
            let mut pinned_fds = 0usize;
            for id in ids {
                check_cancelled(cancel)?;
                let live = staged.and_then(|plan| plan.games.get(id));
                let snapshot = if let Some((snapshot, sources)) = live {
                    crate::restore::check_capture(repo.root(), &snapshot.game, sources)?;
                    if repo.live_entries(sources, |p| {
                        check_cancelled(cancel)?;
                        if p.files >= 10_000 || p.bytes > 1 << 30 { return Err(bad("save grew")); }
                        Ok(())
                    })? != snapshot.entries {
                        return Err(bad("save changed after preparation"));
                    }
                    snapshot.clone()
                } else {
                    repo.read_snapshot(id)?
                };
                references = references
                    .checked_add(snapshot.entries.len())
                    .filter(|v| *v <= MAX_REFERENCES)
                    .ok_or_else(|| bad("remote selection exceeds total entry limit"))?;
                privacy_check(&snapshot)?;
                if snapshot.entries.len() > MAX_ITEMS || snapshot.game.title.len() > 8192 {
                    return Err(bad("game manifest exceeds remote limit"));
                }
                let mut objects = BTreeSet::new();
                let mut object_hashes = Vec::new();
                for e in &snapshot.entries {
                    check_cancelled(cancel)?;
                    let Some(h) = e.object.as_ref() else { continue };
                    if !hash_ok(h) || e.size > MAX_OBJECT {
                        return Err(bad("invalid local object"));
                    }
                    if let Some(existing) = known.get(h) {
                        if existing.size != e.size {
                            return Err(bad("inconsistent object length"));
                        }
                        duplicate_bytes += e.size;
                        if objects.insert(h.clone()) {
                            object_hashes.push(h.clone());
                        }
                        continue;
                    }
                    total = total
                        .checked_add(e.size)
                        .filter(|x| *x <= MAX_TOTAL)
                        .ok_or_else(|| bad("backup exceeds safety limit"))?;
                    let obj_path = if let Some((_, sources)) = live {
                        let src = sources.iter().find(|s| s.location.id == e.location_id)
                            .ok_or_else(|| bad("missing save source"))?;
                        crate::entry_path(&src.physical, Path::new(&e.path))
                    } else {
                        repo.object_path(h)?
                    };
                    let mut file = crate::scan::open_abs(&obj_path, false)?;
                    if !file.metadata()?.is_file() {
                        return Err(bad("invalid local object type"));
                    }
                    let mut hasher = Sha256::new();
                    let mut chunks = Vec::new();
                    let keep_inline =
                        e.size <= INLINE_CAP && inline_used.saturating_add(e.size) <= INLINE_BUDGET;
                    let mut inline_buf = if keep_inline {
                        Vec::with_capacity(e.size as usize)
                    } else {
                        Vec::new()
                    };
                    blocks::scan(&mut file, e.size, incremental, |b| {
                        check_cancelled(cancel)?;
                        hasher.update(b);
                        chunks.push(Part { digest: sha(b), len: b.len() });
                        if keep_inline {
                            inline_buf.extend_from_slice(b);
                        }
                        Ok(())
                    })?;
                    if file.read(&mut [0])? != 0 || format!("{:x}", hasher.finalize()) != *h {
                        return Err(bad("local object changed or corrupt"));
                    }
                    let data = if keep_inline {
                        inline_used = inline_used.saturating_add(e.size);
                        ObjectData::Bytes(inline_buf)
                    } else if pinned_fds < MAX_PINNED_FDS {
                        file.rewind()?;
                        pinned_fds += 1;
                        ObjectData::File(file)
                    } else {
                        ObjectData::Path(obj_path)
                    };
                    objects.insert(h.clone());
                    object_hashes.push(h.clone());
                    known.insert(
                        h.clone(),
                        PreparedObject {
                            size: e.size,
                            chunks,
                            data,
                        },
                    );
                }
                prepared_games.push(PreparedGame {
                    snapshot,
                    object_hashes,
                });
            }
            (prepared_games, known, total, duplicate_bytes, batch)
        };

        // Phase 2: repository lock is released; perform remote uploads with cancellation & progress.
        let games_total = prepared_games.len();
        let mut games_done = 0usize;
        let mut bytes_done = 0u64;
        let mut uploaded_objects = BTreeSet::new();
        let mut seen_chunks = BTreeMap::<String, Block>::new();
        let mut packed_blocks = BTreeMap::<String, Block>::new();
        let mut stats = TransferStats { added: 0, reused: duplicate_bytes };
        let mut games = Vec::new();
        check_cancelled(cancel)?;
        progress(PublishProgress {
            stage: PublishStage::Uploading,
            games_done,
            games_total,
            bytes_done,
            bytes_total: total,
            current_game: prepared_games.first().map(|g| g.snapshot.game.title.clone()),
        });
        self.init()?;
        match &self.inner {
            Transport::Google(d) => {
                // Prefetch is an optimization. Listing failures fall back to the
                // existing per-block queries without aborting the upload.
                let _ = d.prefetch_data_index();
            }
            Transport::Dav(d) => {
                let _ = d.prefetch_data_index();
            }
            _ => {}
        }
        for game in prepared_games {
            check_cancelled(cancel)?;
            let title = game.snapshot.game.title.clone();
            progress(PublishProgress {
                stage: PublishStage::Uploading,
                games_done,
                games_total,
                bytes_done,
                bytes_total: total,
                current_game: Some(title.clone()),
            });
            // Bound outstanding payload to three chunks. Preserve per-transfer
            // rate limits and serial semantics on local folders.
            let lanes = match &self.inner {
                Transport::Google(d) if d.rate.is_none() => 3,
                Transport::OneDrive(d) if d.rate.is_none() => 3,
                Transport::Dav(d) if d.rate.is_none() => 3,
                _ => 1,
            };
            let mut pending: Vec<(String, Vec<u8>, u64)> = Vec::with_capacity(lanes);
            let mut pack_files = Vec::<(String, Vec<u8>, u64)>::new();
            let mut report = |n: u64, added: u64| {
                bytes_done += n;
                stats.added += added;
                if added == 0 { stats.reused += n; }
                progress(PublishProgress {
                    stage: PublishStage::Uploading,
                    games_done,
                    games_total,
                    bytes_done,
                    bytes_total: total,
                    current_game: Some(title.clone()),
                });
            };
            for obj_hash in &game.object_hashes {
                if !uploaded_objects.insert(obj_hash.clone()) {
                    continue;
                }
                let obj = known.get_mut(obj_hash).ok_or_else(|| bad("missing prepared object"))?;
                if format == 3 && obj.size > 0 && obj.size < 128 * 1024 {
                    let mut bytes = vec![0; obj.size as usize];
                    match &mut obj.data {
                        ObjectData::Bytes(all) => {
                            if all.len() != bytes.len() {
                                return Err(bad("local object changed during upload"));
                            }
                            bytes.copy_from_slice(all);
                        }
                        ObjectData::File(file) => {
                            file.rewind()?;
                            file.read_exact(&mut bytes)?;
                        }
                        ObjectData::Path(path) => {
                            crate::scan::open_abs(path, false)?.read_exact(&mut bytes)?;
                        }
                    }
                    if sha(&bytes) != *obj_hash {
                        return Err(bad("local object changed during upload"));
                    }
                    pack_files.push((obj_hash.clone(), bytes, obj.size));
                    continue;
                }
                let mut reopened;
                let input: &mut dyn Read = match &mut obj.data {
                    ObjectData::Bytes(all) => &mut all.as_slice(),
                    ObjectData::File(file) => {
                        file.rewind()?;
                        file
                    }
                    ObjectData::Path(path) => {
                        reopened = crate::scan::open_abs(path, false)?;
                        &mut reopened
                    }
                };
                for part in &obj.chunks {
                    check_cancelled(cancel)?;
                    let n = part.len as u64;
                    let mut bytes = vec![0; part.len];
                    input.read_exact(&mut bytes)?;
                    if sha(&bytes) != part.digest {
                        return Err(bad("local object changed during upload"));
                    }
                    if seen_chunks.contains_key(&part.digest) {
                        // A repeated chunk must be confirmed before counting it.
                        self.flush_chunks(&mut pending, cancel, &mut report)?;
                        report(n, 0);
                        continue;
                    }
                    let (block, bytes) = part.encode(bytes, incremental)?;
                    let key = block.key().to_owned();
                    seen_chunks.insert(part.digest.clone(), block);
                    // OneDrive caches listings per two-digit shard. Keep
                    // writes to the same listing ordered across invalidation.
                    if matches!(self.inner, Transport::OneDrive(_))
                        && pending.iter().any(|(k, ..)| k[..2] == key[..2])
                    {
                        self.flush_chunks(&mut pending, cancel, &mut report)?;
                    }
                    pending.push((key, bytes, n));
                    if pending.len() == lanes {
                        self.flush_chunks(&mut pending, cancel, &mut report)?;
                    }
                }
            }
            self.flush_chunks(&mut pending, cancel, &mut report)?;
            pack_files.sort_by(|a, b| a.0.cmp(&b.0));
            let mut pack = Vec::new();
            let mut members = Vec::new();
            let flush_pack = |remote: &Self,
                              pack: &mut Vec<u8>,
                              members: &mut Vec<(String, u32, u32, u32, u64)>,
                              packed_blocks: &mut BTreeMap<String, Block>,
                              report: &mut dyn FnMut(u64, u64)|
             -> io::Result<()> {
                if pack.is_empty() {
                    return Ok(());
                }
                let key = sha(pack);
                let added = remote.put("data", &key, pack)?;
                let logical: u64 = members.iter().map(|m| m.4).sum();
                report(logical, added);
                for (hash, offset, stored, raw, _) in members.drain(..) {
                    packed_blocks.insert(hash, Block::Packed(key.clone(), offset, stored, raw));
                }
                pack.clear();
                Ok(())
            };
            for (hash, bytes, size) in pack_files {
                check_cancelled(cancel)?;
                let part = Part {
                    digest: hash.clone(),
                    len: bytes.len(),
                };
                let (_, stored) = part.encode(bytes, true)?;
                if !pack.is_empty() && pack.len() + stored.len() > 2 * 1024 * 1024 {
                    flush_pack(
                        self,
                        &mut pack,
                        &mut members,
                        &mut packed_blocks,
                        &mut report,
                    )?;
                }
                let offset = pack.len() as u32;
                let stored_len = stored.len() as u32;
                pack.extend_from_slice(&stored);
                members.push((hash, offset, stored_len, size as u32, size));
            }
            flush_pack(
                self,
                &mut pack,
                &mut members,
                &mut packed_blocks,
                &mut report,
            )?;
            check_cancelled(cancel)?;
            let mut objects = BTreeMap::new();
            for hash in game.object_hashes {
                if let Some(block) = packed_blocks.get(&hash) {
                    objects.insert(hash, vec![block.clone()]);
                    continue;
                }
                let parts = &known[&hash].chunks;
                objects.insert(hash, parts.iter().map(|p| seen_chunks[&p.digest].clone()).collect());
            }
            let snapshot = game.snapshot;
            let identity = incremental.then(|| snapshot.game.clone());
            let snapshot_id = snapshot.id.clone();
            let created_ms = snapshot.created_ms;
            let data = json(&GameRecord { version: format, snapshot, objects })?;
            let digest = sha(&data);
            stats.added += self.put("data", &digest, &data)?;
            games.push(RemoteGame { digest, identity, title: title.clone(), snapshot_id, created_ms });
            games_done += 1;
            progress(PublishProgress {
                stage: PublishStage::Uploading,
                games_done,
                games_total,
                bytes_done,
                bytes_total: total,
                current_game: Some(title),
            });
        }
        check_cancelled(cancel)?;
        progress(PublishProgress {
            stage: PublishStage::Finalizing,
            games_done,
            games_total,
            bytes_done: total,
            bytes_total: total,
            current_game: None,
        });
        let created_ms = batch.as_ref().map(|b| b.created_ms)
            .or_else(|| games.iter().map(|g| g.created_ms).max())
            .ok_or_else(|| bad("empty remote history"))?;
        let library_data = json(&LibraryRecord { version: format, device: device.into(), games, batch })?;
        let v = Version { format, created_ms, device: device.into(), digest: sha(&library_data) };
        stats.added += self.put("history", &v.name()?, &library_data)?;
        Ok((v, stats))
    }
    fn history(&self, v: &Version) -> io::Result<LibraryRecord> {
        self.load_history(v, None)
    }
    fn load_history(&self, v: &Version, repo: Option<&Repository>) -> io::Result<LibraryRecord> {
        if let Some(repo) = repo
            && let Some(data) = cache::read(repo, "history", &v.digest)?
            && let Ok(lib) = parse_history(v, &data)
        {
            return Ok(lib);
        }
        let data = self.fetch("history", &v.name()?, &v.digest, META)?;
        let lib = parse_history(v, &data)?;
        if let Some(repo) = repo {
            let _ = cache::write(repo, "history", &v.digest, &data);
        }
        Ok(lib)
    }
    pub fn inspect(&self, v: &Version) -> io::Result<Vec<RemoteGame>> {
        Ok(self.history(v)?.games)
    }

    fn load_manifest(
        &self,
        version: &Version,
        summary: &RemoteGame,
        repo: Option<&Repository>,
    ) -> io::Result<Snapshot> {
        if let Some(repo) = repo
            && let Some(data) = cache::read(repo, "game", &summary.digest)?
            && let Ok(snap) = parse_manifest(version, summary, &data)
        {
            return Ok(snap);
        }
        let data = self.fetch("data", &summary.digest, &summary.digest, META)?;
        let snap = parse_manifest(version, summary, &data)?;
        if let Some(repo) = repo {
            let _ = cache::write(repo, "game", &summary.digest, &data);
        }
        Ok(snap)
    }
    fn load_record(
        &self,
        version: &Version,
        summary: &RemoteGame,
        repo: Option<&Repository>,
    ) -> io::Result<GameRecord> {
        if let Some(repo) = repo
            && let Some(data) = cache::read(repo, "game", &summary.digest)?
            && parse_manifest(version, summary, &data).is_ok()
        {
            return Ok(serde_json::from_slice(&data)?);
        }
        let data = self.fetch("data", &summary.digest, &summary.digest, META)?;
        parse_manifest(version, summary, &data)?;
        if let Some(repo) = repo {
            let _ = cache::write(repo, "game", &summary.digest, &data);
        }
        Ok(serde_json::from_slice(&data)?)
    }

    /// Browse portable metadata from other devices only (strict legacy contract).
    /// Do not import snapshots, create pins, or request save payloads until launch.
    pub fn continuations(&self, device: &str) -> io::Result<Vec<crate::identity::presets::Preset>> {
        self.browse_continuations(device, None, false)
    }
    /// Browse portable metadata for cloud continuation. Includes other devices
    /// always, and also includes this device's own cloud backups for games that
    /// no longer have live local saves on disk (e.g. after reinstall or bottle reset).
    pub fn continuations_cached(
        &self,
        repo: &Repository,
        device: &str,
    ) -> io::Result<Vec<crate::identity::presets::Preset>> {
        self.browse_continuations(device, Some(repo), false)
    }
    /// Browse the newest cloud save metadata across ALL devices (including this
    /// device) for game-centric cloud browsing and manual restore.
    pub fn continuations_all(
        &self,
        repo: Option<&Repository>,
    ) -> io::Result<Vec<crate::identity::presets::Preset>> {
        self.browse_continuations("", repo, true)
    }
    fn browse_continuations(
        &self,
        device: &str,
        repo: Option<&Repository>,
        include_all_devices: bool,
    ) -> io::Result<Vec<crate::identity::presets::Preset>> {
        use crate::identity::presets::Preset;
        let registry = repo.and_then(|r| crate::identity::Registry::read(r.root()).ok());
        let mut latest = Vec::<Preset>::new();
        let mut seen = BTreeSet::new();
        let now = crate::now_ms();
        for version in self.versions()? {
            let same_device = !include_all_devices && version.device == device;
            if same_device && registry.is_none() {
                continue;
            }
            for summary in self.load_history(&version, repo)?.games {
                if crate::ordering_ms(summary.created_ms, now).is_none()
                    || !seen.insert(summary.digest.clone())
                    || summary.identity.as_ref().is_some_and(|hint| {
                        (same_device
                            && registry
                                .as_ref()
                                .is_some_and(|reg| registry_has_live_local_saves(reg, hint)))
                            || latest.iter().any(|p| {
                                p.created_ms >= summary.created_ms
                                    && crate::identity::work_match::same_history(&p.game, hint)
                            })
                    })
                {
                    continue;
                }
                if seen.len() > MAX_ITEMS {
                    return Err(bad("remote catalog exceeds limits"));
                }
                let snap = self.load_manifest(&version, &summary, repo)?;
                if snap.trigger == crate::Trigger::Safety {
                    continue;
                }
                if same_device
                    && registry
                        .as_ref()
                        .is_some_and(|reg| registry_has_live_local_saves(reg, &snap.game))
                {
                    continue;
                }
                if let Some(old) = latest
                    .iter_mut()
                    .find(|p| crate::identity::work_match::same_history(&p.game, &snap.game))
                {
                    if old.created_ms < snap.created_ms {
                        *old = snap.into();
                    }
                } else {
                    if latest.len() == MAX_GAMES {
                        return Err(bad("too many remote games"));
                    }
                    latest.push(snap.into());
                }
            }
        }
        latest.sort_by_key(|p| std::cmp::Reverse(p.created_ms));
        Ok(latest)
    }
    /// Receipts are ordered by publication, not by the time each game changed.
    /// Never infer identity from a display name or download unrelated payloads.
    pub fn latest_for_game(
        &self,
        device: &str,
        game: &crate::GameIdentity,
        since: i64,
    ) -> io::Result<Option<(Version, Snapshot)>> {
        self.find_latest(device, game, since, None, false, false, false).map(|(found,_)|found)
    }
    pub fn latest_for_game_cached(
        &self,
        repo: &Repository,
        device: &str,
        game: &crate::GameIdentity,
        since: i64,
    ) -> io::Result<Option<(Version, Snapshot)>> {
        self.find_latest(device, game, since, Some(repo), true, false, false).map(|(found,_)|found)
    }
    /// The launch UI can also display one plausible backup for review.
    /// When `since == 0` (fresh install / recreated bottle) or the game's bound
    /// local save locations are missing/empty on disk, same-device backups are
    /// eligible so reinstalling on the same machine restores cloud progress.
    pub fn for_launch(
        &self,
        repo: &Repository,
        device: &str,
        game: &crate::GameIdentity,
        since: i64,
    ) -> io::Result<Option<(Version, Snapshot)>> {
        self.check_for_launch(repo,device,game,since).map(|(found,_)|found)
    }
    /// The second value distinguishes newer history for other works from no update.
    pub fn check_for_launch(&self, repo:&Repository,device:&str, game:&crate::GameIdentity,since:i64)
        -> io::Result<(Option<(Version, Snapshot)>, bool)> {
        let missing_or_empty = since == 0
            || (!game.set_id.is_empty() && local_bound_locations_missing_or_empty(repo, game));
        let effective_since = if missing_or_empty { 0 } else { since };
        self.find_latest(
            device,
            game,
            effective_since,
            Some(repo),
            true,
            true,
            missing_or_empty,
        )
    }
    /// Find the latest matching cloud backup across all devices (including this
    /// device) strictly newer than `since`.
    pub fn for_launch_all_devices(
        &self,
        repo: &Repository,
        game: &crate::GameIdentity,
        since: i64,
    ) -> io::Result<Option<(Version, Snapshot)>> {
        self.find_latest("", game, since, Some(repo), true, true, true).map(|(found,_)|found)
    }
    #[allow(clippy::too_many_arguments)]
    fn find_latest(
        &self,
        device: &str,
        game: &crate::GameIdentity,
        since: i64,
        repo: Option<&Repository>,
        include_unscoped: bool,
        candidates: bool,
        allow_same_device: bool,
    ) -> io::Result<(Option<(Version, Snapshot)>,bool)> {
        let mut unmatched=false;
        use crate::identity::work_match::{classify, compatible_histories};
        let mut latest: Option<(Version, Snapshot)> = None;
        let mut have_exact = false;
        let mut histories = std::collections::BTreeMap::new();
        let now = crate::now_ms();
        // An already-restored older package cannot outrank genuinely newer
        // progress just because both old machines used the same provider.
        for version in self.versions()? {
            if (!allow_same_device && version.device == device) || version.created_ms <= since {
                continue;
            }
            for g in self.load_history(&version, repo)?.games {
                let eligible = |other: &crate::GameIdentity| {
                    let mut local = game.clone();
                    if include_unscoped && other.account.is_none() {
                        local.account = None;
                    }
                    classify(&local, other)
                };
                if g.created_ms <= since
                    || crate::ordering_ms(g.created_ms, now).is_none()
                    {continue;}
                if g.identity.as_ref().is_some_and(|hint| {
                        let q = eligible(hint);
                        !q.automatic()
                            && !(candidates && q == crate::identity::work_match::WorkMatch::Candidate)
                    })
                {
                    unmatched=true;
                    continue;
                }
                let snap = self.load_manifest(&version, &g, repo)?;
                let quality = eligible(&snap.game);
                if snap.trigger==crate::Trigger::Safety {continue;}
                if !quality.automatic()
                        && (have_exact
                            || !candidates
                            || quality != crate::identity::work_match::WorkMatch::Candidate)
                {
                    unmatched=true;
                    continue;
                }
                if quality.automatic() && !have_exact {
                    histories.clear();
                    latest = None;
                    have_exact = true;
                }
                histories.insert(snap.game.set_id.clone(), snap.game.clone());
                if histories.len() > MAX_GAMES {
                    return Err(bad("too many matching save histories"));
                }
                if latest
                    .as_ref()
                    .is_none_or(|(_, old)| (snap.created_ms, &snap.id) > (old.created_ms, &old.id))
                {
                    latest = Some((version.clone(), snap));
                }
            }
        }
        if !have_exact
            && let Some((_, s)) = &latest
            && histories
                .values()
                .any(|g| !classify(g, &s.game).automatic())
        {
            return Err(bad(
                "multiple suggested works; choose the backup in cloud history",
            ));
        }
        if !compatible_histories(histories.values()) {
            return Err(bad(
                "conflicting provider IDs in cloud history; review the source game",
            ));
        }
        Ok((latest,unmatched))
    }
    /// Imports complete verified snapshots to the repository only. No account, directory
    /// association, launch, overwrite, or deletion on the destination machine.
    pub fn retrieve(&self, repo: &Repository, v: &Version) -> io::Result<Vec<String>> {
        self.retrieve_selection(repo, v, None)
    }

    /// Resolve one exact snapshot against the reviewed, checksummed history.
    /// Do not fetch other members or claim a partially imported batch.
    pub fn retrieve_selection(
        &self,
        repo: &Repository,
        v: &Version,
        selected: Option<&str>,
    ) -> io::Result<Vec<String>> {
        self.distinct(repo)?;
        let mut lib = self.load_history(v, Some(repo))?;
        if let Some(id) = selected {
            lib.games.retain(|g| g.snapshot_id == id);
            if lib.games.len() != 1 {
                return Err(bad("snapshot not in reviewed backup"));
            }
            lib.batch = None;
        }
        let games = lib.games;
        let mut records = Vec::new();
        for g in &games {
            records.push(self.load_record(v, g, Some(repo))?);
        }

        let owner =
            |g: &crate::GameIdentity| (g.install_id.clone(), g.backend.clone(), g.account.clone());
        let mut missing = Vec::<MissingObject>::new();
        let mut candidates = BTreeMap::<String, Vec<PathBuf>>::new();
        {
            let _guard = repo.lock()?;
            let mut owners = BTreeMap::new();
            let snapshots = repo.list_snapshots()?;
            for old in &snapshots {
                let who = owner(&old.game);
                if owners
                    .insert(old.game.set_id.clone(), who.clone())
                    .is_some_and(|v| v != who)
                {
                    return Err(bad("inconsistent local save-set owner"));
                }
            }
            let mut total = 0u64;
            let mut references = 0usize;
            let mut checked = BTreeSet::new();
            let mut needs_local = BTreeSet::new();
            for rec in &records {
                let s = &rec.snapshot;
                if rec.version != v.format || s.entries.len() > MAX_ITEMS || rec.objects.len() > MAX_ITEMS
                {
                    return Err(bad("unsupported remote game manifest"));
                }
                references = references
                    .checked_add(s.entries.len())
                    .filter(|v| *v <= MAX_REFERENCES)
                    .ok_or_else(|| bad("remote history exceeds total entry limit"))?;
                privacy_check(s)?;
                let who = owner(&s.game);
                if owners
                    .insert(s.game.set_id.clone(), who.clone())
                    .is_some_and(|v| v != who)
                {
                    return Err(bad("conflicting save-set owner"));
                }
                let mut seen = BTreeSet::new();
                for e in &s.entries {
                    let Some(h) = e.object.as_ref() else { continue };
                    if !hash_ok(h) || e.size > MAX_OBJECT {
                        return Err(bad("invalid remote object"));
                    }
                    let chunks = rec
                        .objects
                        .get(h)
                        .ok_or_else(|| bad("missing chunk descriptor"))?;
                    Block::validate_all(chunks, rec.version, e.size)?;
                    seen.insert(h.clone());
                    if !checked.insert((h.clone(), e.size)) {
                        continue;
                    }
                    total = total
                        .checked_add(e.size)
                        .filter(|x| *x <= MAX_TOTAL)
                        .ok_or_else(|| bad("retrieval exceeds safety limit"))?;
                    if repo.verify_object(h, e.size).is_ok() {
                        continue;
                    }
                    if batch::available_bytes(repo.root())? < e.size.saturating_add(4 << 20) {
                        return Err(io::Error::new(
                            io::ErrorKind::StorageFull,
                            "insufficient space for remote object",
                        ));
                    }
                    if (rec.version == 2 || rec.version == 3)
                        && chunks.iter().any(|b| matches!(b, Block::Content(..)))
                    {
                        needs_local.insert(s.game.set_id.clone());
                    }
                    missing.push(MissingObject {
                        hash: h.clone(),
                        size: e.size,
                        chunks: chunks.clone(),
                        format: rec.version,
                        set_id: s.game.set_id.clone(),
                    });
                }
                if seen.len() != rec.objects.len() {
                    return Err(bad("unreferenced remote object descriptor"));
                }
            }
            for rec in &records {
                let s = &rec.snapshot;
                if !needs_local.contains(&s.game.set_id) || candidates.contains_key(&s.game.set_id) {
                    continue;
                }
                let mut matching: Vec<&Snapshot> = snapshots
                    .iter()
                    .filter(|old| {
                        old.game.set_id == s.game.set_id || guided::matches_game(&old.game, &s.game)
                    })
                    .collect();
                matching.sort_by_key(|old| std::cmp::Reverse(old.created_ms));
                let mut paths = BTreeSet::new();
                for old in matching.into_iter().take(3) {
                    for entry in &old.entries {
                        if let Some(prev) = &entry.object
                            && entry.size > 64 * 1024
                            && let Ok(path) = repo.object_path(prev)
                            && path.is_file()
                        {
                            paths.insert(path);
                        }
                    }
                }
                if !paths.is_empty() {
                    candidates.insert(s.game.set_id.clone(), paths.into_iter().collect());
                }
            }
        }

        let mut indexes = BTreeMap::new();
        for (set_id, paths) in &candidates {
            indexes.insert(set_id.clone(), LocalBlocks::scan(paths)?);
        }
        let packs = PackCache::default();
        let empty = LocalBlocks::default();
        let mut packed_or_multi = Vec::new();
        let mut single_remote = Vec::new();
        for object in missing {
            let is_packed = matches!(object.chunks.first(), Some(Block::Packed(..)));
            if is_packed || object.chunks.len() != 1 {
                packed_or_multi.push(object);
            } else {
                single_remote.push(object);
            }
        }
        packed_or_multi.sort_by(|a, b| {
            fn pack_key(o: &MissingObject) -> Option<&str> {
                match o.chunks.first() {
                    Some(Block::Packed(k, ..)) => Some(k.as_str()),
                    _ => None,
                }
            }
            pack_key(a)
                .cmp(&pack_key(b))
                .then_with(|| a.hash.cmp(&b.hash))
        });
        let mut staged = BTreeMap::<String, tempfile::TempPath>::new();
        for object in &packed_or_multi {
            let local = indexes.get(&object.set_id).unwrap_or(&empty);
            let path = self.assemble_object(object, local, &packs)?;
            staged.insert(object.hash.clone(), path);
        }
        let lanes = self.download_lanes().max(1);
        for batch in single_remote.chunks(lanes) {
            if batch.len() <= 1 {
                for object in batch {
                    let local = indexes.get(&object.set_id).unwrap_or(&empty);
                    let path = self.assemble_object(object, local, &packs)?;
                    staged.insert(object.hash.clone(), path);
                }
            } else {
                let results = std::thread::scope(|scope| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    for object in batch {
                        let tx = tx.clone();
                        let local = indexes.get(&object.set_id).unwrap_or(&empty);
                        let packs = &packs;
                        std::thread::Builder::new().spawn_scoped(scope, move || {
                            let res = self.assemble_object(object, local, packs);
                            let _ = tx.send((object.hash.clone(), res));
                        })?;
                    }
                    drop(tx);
                    let mut out = Vec::with_capacity(batch.len());
                    for item in rx {
                        out.push(item);
                    }
                    Ok::<_, io::Error>(out)
                })?;
                for (hash, result) in results {
                    staged.insert(hash, result?);
                }
            }
        }

        let guard = repo.lock()?;
        let mut owners = BTreeMap::new();
        for old in repo.list_snapshots()? {
            let who = owner(&old.game);
            if owners
                .insert(old.game.set_id, who.clone())
                .is_some_and(|v| v != who)
            {
                return Err(bad("inconsistent local save-set owner"));
            }
        }
        let mut done = Vec::new();
        for rec in records {
            let s = rec.snapshot;
            let who = owner(&s.game);
            if owners
                .insert(s.game.set_id.clone(), who.clone())
                .is_some_and(|v| v != who)
            {
                return Err(bad("conflicting save-set owner"));
            }
            for e in &s.entries {
                let Some(h) = e.object.as_ref() else { continue };
                if repo.verify_object(h, e.size).is_ok() {
                    continue;
                }
                let temp_path = staged
                    .get(h)
                    .ok_or_else(|| bad("missing staged remote object"))?;
                let mut file = File::open(temp_path)?;
                guard.put_object(&mut file, h, e.size)?;
            }
            crate::identity::Registry::update(repo.root(), |reg| {
                for install in &reg.installations {
                    for set in &install.sets {
                        if set.id == s.game.set_id
                            && (install.id != s.game.install_id
                                || set.backend != s.game.backend
                                || set.account != s.game.account)
                        {
                            return Err(bad("local registry owner mismatch"));
                        }
                    }
                }
                reg.remember_import(&s.game, &s.locations)?;
                reg.validate()?;
                guard.publish_snapshot(&s)
            })?;
            done.push(s.id);
        }
        if let Some(b) = lib.batch {
            batch::validate(repo, &b)?;
            let dir = repo.root().join("library");
            batch::directory(&dir, true)?;
            let path = dir.join(format!("{}.json", b.id));
            match batch::put_record(repo, &path, &b, false) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let old: Batch = batch::read_record(&path)?;
                    if json(&old)? != json(&b)? {
                        return Err(bad("local batch ID collision"));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }

    fn download_lanes(&self) -> usize {
        match &self.inner {
            Transport::Google(d) if d.rate.is_none() => 4,
            Transport::OneDrive(d) if d.rate.is_none() => 4,
            Transport::Dav(d) if d.rate.is_none() => 4,
            _ => 1,
        }
    }

    fn assemble_object(
        &self,
        object: &MissingObject,
        local: &LocalBlocks,
        packs: &PackCache,
    ) -> io::Result<tempfile::TempPath> {
        let mut tmp = tempfile::NamedTempFile::new()?;
        let mut hasher = Sha256::new();
        let mut remaining = object.size;
        let lanes = self.download_lanes();
        let mut index = 0usize;
        while index < object.chunks.len() {
            let window = (object.chunks.len() - index).min(lanes.max(1));
            let mut decoded: Vec<Option<Vec<u8>>> = vec![None; window];
            let mut remote_jobs = Vec::new();
            let mut left = remaining;
            for offset in 0..window {
                let block = &object.chunks[index + offset];
                let raw = block.len(left);
                if (object.format == 2 || object.format == 3)
                    && let Some(bytes) = local.reuse(block, raw)?
                {
                    decoded[offset] = Some(bytes);
                } else {
                    remote_jobs.push(offset);
                }
                left -= raw as u64;
            }
            if remote_jobs.len() <= 1 {
                if let Some(&offset) = remote_jobs.first() {
                    let mut left = remaining;
                    for prev in 0..offset {
                        left -= object.chunks[index + prev].len(left) as u64;
                    }
                    decoded[offset] =
                        Some(object.chunks[index + offset].read(self, left, Some(packs))?);
                }
            } else {
                let results = std::thread::scope(|scope| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    for &offset in &remote_jobs {
                        let tx = tx.clone();
                        let block = object.chunks[index + offset].clone();
                        let mut left = remaining;
                        for prev in 0..offset {
                            left -= object.chunks[index + prev].len(left) as u64;
                        }
                        std::thread::Builder::new().spawn_scoped(scope, move || {
                            let _ = tx.send((offset, block.read(self, left, Some(packs))));
                        })?;
                    }
                    drop(tx);
                    let mut out = Vec::new();
                    for item in rx {
                        out.push(item);
                    }
                    Ok::<_, io::Error>(out)
                })?;
                for (offset, result) in results {
                    decoded[offset] = Some(result?);
                }
            }
            for bytes in decoded {
                let bytes = bytes.ok_or_else(|| bad("incomplete chunk window"))?;
                hasher.update(&bytes);
                tmp.write_all(&bytes)?;
                remaining -= bytes.len() as u64;
            }
            index += window;
        }
        if remaining != 0 || format!("{:x}", hasher.finalize()) != object.hash {
            return Err(bad("retrieved object digest mismatch"));
        }
        tmp.as_file().sync_all()?;
        Ok(tmp.into_temp_path())
    }
}

struct MissingObject {
    hash: String,
    size: u64,
    chunks: Vec<Block>,
    format: u32,
    set_id: String,
}

#[derive(Clone)]
struct LocalBlockRef {
    path: PathBuf,
    offset: u64,
    raw_len: u32,
    raw_digest: String,
}

#[derive(Default)]
struct LocalBlocks {
    raw: BTreeMap<String, LocalBlockRef>,
    stored: BTreeMap<String, LocalBlockRef>,
}

impl LocalBlocks {
    fn scan(paths: &[PathBuf]) -> io::Result<Self> {
        let mut index = Self::default();
        for path in paths {
            let mut file = crate::scan::open_abs(path, false)?;
            let size = file.metadata()?.len();
            if size <= 64 * 1024 {
                continue;
            }
            let mut offset = 0u64;
            blocks::scan(&mut file, size, true, |bytes| {
                let digest = sha(bytes);
                let part = Part {
                    digest: digest.clone(),
                    len: bytes.len(),
                };
                let (block, _) = part.encode(bytes.to_vec(), true)?;
                let entry = LocalBlockRef {
                    path: path.clone(),
                    offset,
                    raw_len: bytes.len() as u32,
                    raw_digest: digest.clone(),
                };
                index.raw.entry(digest).or_insert_with(|| entry.clone());
                index
                    .stored
                    .entry(block.key().to_owned())
                    .or_insert(entry);
                offset += bytes.len() as u64;
                Ok(())
            })?;
        }
        Ok(index)
    }

    fn reuse(&self, block: &Block, raw: usize) -> io::Result<Option<Vec<u8>>> {
        let found = match block {
            Block::Fixed(_) | Block::Packed(..) => None,
            Block::Content(key, len, stored) if *len as usize == raw => {
                if stored == len {
                    self.raw.get(key)
                } else {
                    self.stored.get(key)
                }
            }
            Block::Content(..) => None,
        };
        let Some(found) = found else {
            return Ok(None);
        };
        if found.raw_len as usize != raw {
            return Ok(None);
        }
        let mut file = crate::scan::open_abs(&found.path, false)?;
        file.seek(SeekFrom::Start(found.offset))?;
        let mut bytes = vec![0; raw];
        file.read_exact(&mut bytes)?;
        if sha(&bytes) != found.raw_digest {
            return Err(bad("local reused block digest mismatch"));
        }
        Ok(Some(bytes))
    }
}
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn parse_history(v: &Version, data: &[u8]) -> io::Result<LibraryRecord> {
    let lib: LibraryRecord = serde_json::from_slice(data)?;
    if lib.version != v.format
        || lib
            .batch
            .as_ref()
            .map(|b| b.created_ms)
            .or_else(|| lib.games.iter().map(|g| g.created_ms).max())
            != Some(v.created_ms)
        || lib.device != v.device
        || lib.games.is_empty()
        || lib.games.len() > MAX_GAMES
    {
        return Err(bad("unsupported remote history"));
    }
    if lib.games.iter().any(|g| {
        !hash_ok(&g.digest)
            || !id_ok(&g.snapshot_id)
            || g.title.chars().any(char::is_control)
            || g.title.len() > 8192
    }) {
        return Err(bad("invalid remote game summary"));
    }
    if let Some(b) = &lib.batch {
        if !id_ok(&b.id) || b.version != 1 || b.items.len() > MAX_GAMES {
            return Err(bad("invalid remote batch header"));
        }
        for i in &b.items {
            identity_privacy(&i.game)?;
        }
        let refs: BTreeSet<_> = b
            .items
            .iter()
            .filter_map(|i| i.snapshot_id.as_ref())
            .collect();
        let actual: BTreeSet<_> = lib.games.iter().map(|g| &g.snapshot_id).collect();
        if refs != actual || actual.len() != lib.games.len() {
            return Err(bad("remote batch references mismatch"));
        }
    }
    Ok(lib)
}

fn parse_manifest(version: &Version, summary: &RemoteGame, data: &[u8]) -> io::Result<Snapshot> {
    let rec: GameRecord = serde_json::from_slice(data)?;
    let snap = rec.snapshot;
    if rec.version != version.format
        || snap.id != summary.snapshot_id
        || summary
            .identity
            .as_ref()
            .is_some_and(|hint| hint != &snap.game)
        || snap.created_ms != summary.created_ms
        || snap.game.title != summary.title
    {
        return Err(bad("remote game summary mismatch"));
    }
    privacy_check(&snap)?;
    Ok(snap)
}

fn identity_privacy(g: &crate::GameIdentity) -> io::Result<()> {
    // Avoid exporting path-shaped text under a pre-existing snapshot ID.
    fn label(x: &str) -> bool {
        x.len() <= 8192
            && !x.chars().any(char::is_control)
            && !x.contains('\\')
            && !x.contains(":/")
            && !x.contains("~/")
            && !x
                .split(|c: char| c.is_whitespace() || "([=:\"'".contains(c))
                .any(|word| word.starts_with('/'))
    }
    if !id_ok(&g.install_id)
        || !id_ok(&g.set_id)
        || !label(&g.title)
        || !label(&g.backend)
        || !label(&g.source)
        || [
            &g.original_title,
            &g.developer,
            &g.account,
            &g.container_label,
            &g.steam_app_id,
        ]
        .into_iter()
        .flatten()
        .any(|s| !label(s))
        || g.bindings.iter().any(|(k, v)| !label(k) || !label(v))
    {
        return Err(bad("nonportable identity metadata"));
    }
    Ok(())
}
fn privacy_check(s: &Snapshot) -> io::Result<()> {
    s.validate()?;
    identity_privacy(&s.game)
}

fn path_has_live_save_content(path: &Path, single_file: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_symlink() {
        return false;
    }
    if single_file {
        return meta.is_file();
    }
    if !meta.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let ignored = name.to_str().is_some_and(|s| {
            s.eq_ignore_ascii_case(".ds_store")
                || s.eq_ignore_ascii_case("thumbs.db")
                || s.eq_ignore_ascii_case("desktop.ini")
        });
        if !ignored {
            return true;
        }
    }
    false
}

fn registry_has_live_local_saves(
    registry: &crate::identity::Registry,
    target: &crate::GameIdentity,
) -> bool {
    registry.installations.iter().any(|install| {
        install.key.is_some()
            && install.sets.iter().any(|set| {
                !set.imported_only
                    && !set.locations.is_empty()
                    && crate::identity::work_match::classify(&install.game(set), target).automatic()
                    && set.locations.iter().any(|loc| {
                        loc.physical
                            .as_deref()
                            .is_some_and(|p| path_has_live_save_content(p, loc.single_file))
                    })
            })
    })
}

fn local_bound_locations_missing_or_empty(repo: &Repository, game: &crate::GameIdentity) -> bool {
    let Ok(registry) = crate::identity::Registry::read(repo.root()) else {
        return false;
    };
    let Some(set) = registry.installations.iter().find_map(|install| {
        install.key.as_ref()?;
        install
            .sets
            .iter()
            .find(|s| !s.imported_only && s.id == game.set_id && !s.locations.is_empty())
    }) else {
        return false;
    };
    !set.locations.iter().any(|loc| {
        loc.physical
            .as_deref()
            .is_some_and(|p| path_has_live_save_content(p, loc.single_file))
    })
}

/// Private local random identifier, never derived from a host, account, or network address.
pub fn device_id(repo: &Repository) -> io::Result<String> {
    let _guard = repo.lock()?;
    let path = repo.root().join("remote-device-v1");
    let read = || -> io::Result<String> {
        let mut opt = fs::OpenOptions::new();
        use std::os::unix::fs::OpenOptionsExt;
        let f = opt
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        if !f.metadata()?.is_file() {
            return Err(bad("invalid local device file"));
        }
        let b = bounded(f, 36)?;
        let s = String::from_utf8(b).map_err(|_| bad("invalid local device ID"))?;
        if !id_ok(&s) {
            return Err(bad("invalid local device ID"));
        }
        Ok(s)
    };
    match read() {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let id = Uuid::new_v4().to_string();
            let mut tmp = tempfile::NamedTempFile::new_in(repo.root())?;
            tmp.write_all(id.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(path)?;
            File::open(repo.root())?.sync_all()?;
            Ok(id)
        }
        Err(e) => Err(e),
    }
}

use std::{
    ffi::{CStr, CString},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
};
struct Folder {
    root: File,
    path: PathBuf,
}
fn leaf(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(bad("invalid storage component"));
    }
    CString::new(name).map_err(|_| bad("invalid storage component"))
}
fn open_at(d: &File, name: &str, flags: i32) -> io::Result<File> {
    let name = leaf(name)?;
    // SAFETY: live directory fd, nul-terminated component; on success ownership transfers once.
    let fd = unsafe {
        libc::openat(
            d.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn child_dir(d: &File, name: &str, create: bool) -> io::Result<File> {
    if create {
        let p = leaf(name)?;
        if unsafe { libc::mkdirat(d.as_raw_fd(), p.as_ptr(), 0o700) } != 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        } else {
            d.sync_all()?;
        }
    }
    open_at(d, name, libc::O_RDONLY | libc::O_DIRECTORY)
}
impl Folder {
    fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let chosen = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        let path = fs::canonicalize(path)?;
        let root = crate::scan::open_abs(&path, true)?;
        let chosen = chosen.metadata()?;
        let actual = root.metadata()?;
        if (chosen.dev(), chosen.ino()) != (actual.dev(), actual.ino()) {
            return Err(bad("external folder changed while opening"));
        }
        Ok(Self { root, path })
    }
    fn verify_binding(&self) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let current = crate::scan::open_abs(&self.path, true)?.metadata()?;
        let opened = self.root.metadata()?;
        if (current.dev(), current.ino()) != (opened.dev(), opened.ino()) {
            return Err(bad("external folder changed after opening"));
        }
        Ok(())
    }
    fn bucket(&self, name: &str, create: bool) -> io::Result<File> {
        child_dir(&child_dir(&self.root, NS, create)?, name, create)
    }
    fn get(&self, bucket: &str, key: &str, n: usize) -> io::Result<Option<Vec<u8>>> {
        let r = (|| {
            let d = self.bucket(bucket, false)?;
            let f = open_at(&d, key, libc::O_RDONLY)?;
            if !f.metadata()?.is_file() {
                return Err(bad("invalid storage entry"));
            }
            bounded(f, n)
        })();
        match r {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn put(&self, bucket: &str, key: &str, data: &[u8]) -> io::Result<()> {
        let d = self.bucket(bucket, false)?;
        let tmp = format!(".staging-{}", Uuid::new_v4());
        let mut f = open_at(&d, &tmp, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
        let temp = leaf(&tmp)?;
        let dst = leaf(key)?;
        let r = (|| {
            f.write_all(data)?;
            f.sync_all()?;
            if unsafe { libc::linkat(d.as_raw_fd(), temp.as_ptr(), d.as_raw_fd(), dst.as_ptr(), 0) }
                != 0
            {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
            d.sync_all()
        })();
        // Remove only this invocation's staging name, never a published history or object.
        unsafe { libc::unlinkat(d.as_raw_fd(), temp.as_ptr(), 0) };
        r
    }
    fn list_bucket(&self, bucket: &str) -> io::Result<Vec<RemoteObject>> {
        self.verify_binding()?;
        let _d = match self.bucket(bucket, false) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for entry in fs::read_dir(self.path.join(NS).join(bucket))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if bucket == "data" && !hash_ok(name) {
                continue;
            }
            if bucket == "history" && Version::parse(name).is_none() {
                continue;
            }
            if !entry.file_type()?.is_file() {
                continue;
            }
            let meta = entry.metadata()?;
            let created_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or_else(unknown_created_ms);
            out.push(RemoteObject {
                key: name.into(),
                size: meta.len(),
                created_ms,
            });
        }
        Ok(out)
    }
    fn delete(&self, bucket: &str, key: &str) -> io::Result<()> {
        if (bucket == "data" && !hash_ok(key))
            || (bucket == "history" && Version::parse(key).is_none())
            || !matches!(bucket, "data" | "history")
        {
            return Err(bad("invalid remote object key"));
        }
        self.verify_binding()?;
        let d = self.bucket(bucket, false)?;
        if unsafe { libc::unlinkat(d.as_raw_fd(), leaf(key)?.as_ptr(), 0) } != 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
        }
        d.sync_all()
    }
    fn versions(&self) -> io::Result<Vec<Version>> {
        let d = match self.bucket("history", false) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        use std::os::fd::IntoRawFd;
        let fd = d.into_raw_fd();
        let dir = unsafe { libc::fdopendir(fd) };
        if dir.is_null() {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(e);
        }
        struct Close(*mut libc::DIR);
        impl Drop for Close {
            fn drop(&mut self) {
                unsafe { libc::closedir(self.0) };
            }
        }
        let _close = Close(dir);
        let mut v = Vec::new();
        for _ in 0..MAX_ITEMS {
            #[cfg(target_os = "linux")]
            let errno = unsafe { libc::__errno_location() };
            #[cfg(target_os = "macos")]
            let errno = unsafe { libc::__error() };
            unsafe { *errno = 0 };
            let entry = unsafe { libc::readdir(dir) };
            if entry.is_null() {
                return if unsafe { *errno } == 0 {
                    Ok(v)
                } else {
                    Err(io::Error::last_os_error())
                };
            }
            let c = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if let Some(r) = c.to_str().ok().and_then(Version::parse) {
                v.push(r)
            }
        }
        Err(bad("remote history listing exceeds limit"))
    }
}

struct Dav {
    http: http::Client,
    root: Url,
    credentials: Option<(String, String)>,
    rate: Option<u64>,
    ready: std::sync::atomic::AtomicBool,
    prefetched: std::sync::atomic::AtomicBool,
    known: std::sync::Mutex<BTreeSet<String>>,
}
impl Dav {
    fn url(&self, path: &str) -> io::Result<Url> {
        self.root.join(path).map_err(|_| bad("invalid DAV path"))
    }
    fn call(
        &self,
        method: &str,
        url: &Url,
        headers: &[String],
        body: Option<&[u8]>,
        cap: usize,
    ) -> io::Result<(u16, Vec<u8>)> {
        let mut owned = Vec::new();
        for header in headers {
            let (name, value) = header
                .split_once(':')
                .ok_or_else(|| bad("invalid DAV header"))?;
            owned.push((name.trim().to_owned(), value.trim().to_owned()));
        }
        if let Some((user, pass)) = &self.credentials {
            let token = format!(
                "Basic {}",
                base64_encode(format!("{user}:{pass}").as_bytes())
            );
            owned.push(("Authorization".into(), token));
        }
        let refs: Vec<(&str, &str)> = owned
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let reply = self.http.request(
            method,
            url,
            &refs,
            body,
            cap,
            self.rate,
            &|| Ok(()),
        )?;
        Ok((reply.status, reply.body))
    }
    fn known(&self, bucket: &str, key: &str) -> bool {
        self.known
            .lock()
            .map(|set| set.contains(&format!("{bucket}/{key}")))
            .unwrap_or(false)
    }
    fn remember(&self, bucket: &str, key: &str) {
        if let Ok(mut set) = self.known.lock() {
            set.insert(format!("{bucket}/{key}"));
        }
    }
    fn prefetch_data_index(&self) -> io::Result<()> {
        if self.prefetched.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let objects = self.list_bucket("data")?;
        if let Ok(mut set) = self.known.lock() {
            for obj in objects {
                set.insert(format!("data/{}", obj.key));
            }
        }
        self.prefetched
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }
    fn init(&self) -> io::Result<()> {
        if self.ready.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        for url in [self.root.clone(), self.url("data/")?, self.url("history/")?] {
            let (status, _) = self.call("MKCOL", &url, &[], None, 65536)?;
            if !matches!(status, 201 | 405) {
                return Err(bad("WebDAV collection creation failed"));
            }
        }
        self.ready
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }
    fn get(&self, bucket: &str, key: &str, cap: usize) -> io::Result<Option<Vec<u8>>> {
        // Many DAV servers send a small HTML error body with 404; it is not object data.
        let (status, b) = self.call(
            "GET",
            &self.url(&format!("{bucket}/{key}"))?,
            &[],
            None,
            cap,
        )?;
        match status {
            200 if b.len() <= cap => Ok(Some(b)),
            404 => Ok(None),
            _ => Err(bad("WebDAV object read failed")),
        }
    }
    fn put(&self, bucket: &str, key: &str, data: &[u8]) -> io::Result<u16> {
        let dst = self.url(&format!("{bucket}/{key}"))?;
        let tmp = self.url(&format!("{bucket}/.staging-{}", Uuid::new_v4()))?;
        let (status, _) =
            self.call("PUT", &tmp, &["If-None-Match: *".into()], Some(data), 65536)?;
        if !matches!(status, 201 | 204) {
            return Err(bad("WebDAV staging write failed"));
        }
        let (status, b) = self.call("GET", &tmp, &[], None, data.len().max(65536))?;
        if status != 200 || b != data {
            return Err(bad("WebDAV staging verification failed"));
        }
        let (status, _) = self.call(
            "MOVE",
            &tmp,
            &["Overwrite: F".into(), format!("Destination: {dst}")],
            None,
            65536,
        )?;
        // 412 means a concurrent writer won; the caller must still verify those exact bytes.
        if !matches!(status, 201 | 204 | 412) {
            return Err(bad("WebDAV immutable commit failed"));
        }
        Ok(status)
    }
    fn list_bucket(&self, bucket: &str) -> io::Result<Vec<RemoteObject>> {
        if !matches!(bucket, "data" | "history") {
            return Err(bad("invalid remote object key"));
        }
        let base = self.url(&format!("{bucket}/"))?;
        let (status, b) = self.call("PROPFIND", &base, &["Depth: 1".into()], None, META)?;
        if status == 404 {
            return Ok(vec![]);
        }
        if status != 207 {
            return Err(bad("WebDAV listing failed"));
        }
        let xml = std::str::from_utf8(&b).map_err(|_| bad("invalid DAV listing"))?;
        let doc = roxmltree::Document::parse(xml).map_err(|_| bad("invalid DAV listing"))?;
        let mut out = Vec::new();
        for entry in doc
            .descendants()
            .filter(|n| n.has_tag_name(("DAV:", "response")))
        {
            let Some(href) = entry
                .descendants()
                .find(|n| n.has_tag_name(("DAV:", "href")))
                .and_then(|n| n.text())
            else {
                continue;
            };
            let Ok(url) = base.join(href.trim()) else { continue };
            if url.origin() != base.origin()
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                continue;
            }
            let Some(name) = url
                .path_segments()
                .and_then(|mut s| s.next_back())
                .map(|s| {
                    percent_encoding::percent_decode_str(s)
                        .decode_utf8_lossy()
                        .into_owned()
                })
            else {
                continue;
            };
            if bucket == "data" && !hash_ok(&name) {
                continue;
            }
            if bucket == "history" && Version::parse(&name).is_none() {
                continue;
            }
            let size = entry
                .descendants()
                .find(|n| n.has_tag_name(("DAV:", "getcontentlength")))
                .and_then(|n| n.text())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let created_ms = entry
                .descendants()
                .find(|n| {
                    n.has_tag_name(("DAV:", "creationdate"))
                        || n.has_tag_name(("DAV:", "getlastmodified"))
                })
                .and_then(|n| n.text())
                .and_then(parse_created_ms)
                .unwrap_or_else(unknown_created_ms);
            out.push(RemoteObject {
                key: name,
                size,
                created_ms,
            });
        }
        Ok(out)
    }
    fn delete(&self, bucket: &str, key: &str) -> io::Result<()> {
        if (bucket == "data" && !hash_ok(key))
            || (bucket == "history" && Version::parse(key).is_none())
            || !matches!(bucket, "data" | "history")
        {
            return Err(bad("invalid remote object key"));
        }
        let (status, _) = self.call(
            "DELETE",
            &self.url(&format!("{bucket}/{key}"))?,
            &[],
            None,
            65536,
        )?;
        if matches!(status, 200 | 204 | 404) {
            if let Ok(mut set) = self.known.lock() {
                set.remove(&format!("{bucket}/{key}"));
            }
            Ok(())
        } else {
            Err(bad("WebDAV delete failed"))
        }
    }
    fn versions(&self) -> io::Result<Vec<Version>> {
        let base = self.url("history/")?;
        let (status, b) = self.call("PROPFIND", &base, &["Depth: 1".into()], None, META)?;
        if status == 404 {
            return Ok(vec![]);
        }
        if status != 207 {
            return Err(bad("WebDAV history listing failed"));
        }
        Self::history_xml(&base, &b)
    }
    fn history_xml(base: &Url, body: &[u8]) -> io::Result<Vec<Version>> {
        let xml = std::str::from_utf8(body).map_err(|_| bad("invalid DAV history XML"))?;
        let opts = roxmltree::ParsingOptions {
            nodes_limit: 500_000,
            ..Default::default()
        };
        let doc = roxmltree::Document::parse_with_options(xml, opts)
            .map_err(|_| bad("invalid DAV history XML"))?;
        let root = doc.root_element();
        if !root.has_tag_name(("DAV:", "multistatus")) {
            return Err(bad("invalid DAV history listing"));
        }
        let mut v = Vec::new();
        for entry in root
            .children()
            .filter(|n| n.has_tag_name(("DAV:", "response")))
        {
            let status_ok = |node: roxmltree::Node<'_, '_>| {
                let line: String = node
                    .children()
                    .filter(|n| n.is_text())
                    .filter_map(|n| n.text())
                    .collect();
                let mut words = line.split_ascii_whitespace();
                words.next().is_some_and(|s| s.starts_with("HTTP/"))
                    && words.next().is_some_and(|s| s == "200")
            };
            let tag = |n: roxmltree::Node<'_, '_>, name| n.has_tag_name(("DAV:", name));
            if entry.children().any(|n| tag(n, "status") && !status_ok(n)) {
                continue;
            }
            let mut props = entry.children().filter(|n| tag(*n, "propstat")).peekable();
            if props.peek().is_some()
                && !props.any(|p| p.children().any(|n| tag(n, "status") && status_ok(n)))
            {
                continue;
            }
            let Some(href) = entry.children().find(|n| tag(*n, "href")) else {
                continue;
            };
            let h: String = href
                .children()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect();
            let Ok(u) = base.join(h.trim()) else { continue };
            if u.origin() != base.origin()
                || u.query().is_some()
                || u.fragment().is_some()
                || !u.username().is_empty()
                || u.password().is_some()
            {
                continue;
            }
            // Compare segments, not decoded whole paths: encodings of a UTF-8
            // byte can vary in case, but an encoded slash is never a separator.
            let mut segments = u.path_segments().into_iter().flatten();
            let prefix = base.path().trim_end_matches('/').split('/').skip(1);
            if !prefix.into_iter().all(|part| {
                segments.next().is_some_and(|other| {
                    percent_encoding::percent_decode_str(part)
                        .eq(percent_encoding::percent_decode_str(other))
                })
            }) {
                continue;
            }
            let Some(name) = segments.next() else {
                continue;
            };
            if segments.next().is_some() {
                continue;
            }
            if let Some(r) = percent_encoding::percent_decode_str(name)
                .decode_utf8()
                .ok()
                .and_then(|s| Version::parse(&s))
            {
                v.push(r);
                if v.len() > MAX_ITEMS {
                    return Err(bad("remote history listing exceeds limit"));
                }
            }
        }
        Ok(v)
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
