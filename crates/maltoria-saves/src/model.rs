//! Wire types shared by storage, offline transfer and restore.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_ENTRIES: usize = 1_000_000;
pub const MAX_LOCATIONS: usize = 1024;
pub const MAX_MANIFEST_BYTES: u64 = 128 << 20;
pub const MAX_FILE_BYTES: u64 = 1 << 40;
pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
#[derive(Debug)]
pub enum FilenameIssue { NotPortable(String), Ambiguous(String) }
impl std::fmt::Display for FilenameIssue {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        match self {
            Self::NotPortable(n)=>write!(f,"save filename {n:?} is not portable"),
            Self::Ambiguous(n)=>write!(f,"ambiguous normalized filename: {n:?}"),
        }
    }
}
impl std::error::Error for FilenameIssue {}
impl From<FilenameIssue> for io::Error {
    fn from(value:FilenameIssue)->Self{io::Error::new(io::ErrorKind::InvalidData,value)}
}
pub fn is_id(s: &str) -> bool {
    uuid::Uuid::parse_str(s)
        .is_ok_and(|id| id.get_version_num() == 4 && id.hyphenated().to_string() == s)
}
pub fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn portable_relative(s: &str) -> bool {
    s.len() <= 4096
        && (s.is_empty() || (s.split('/').count() <= 128 && s.split('/').all(safe_component)))
}
pub fn safe_component(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !s.is_empty()
        && s.len() <= 255
        && !matches!(s, "." | "..")
        && !s.ends_with([' ', '.'])
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && !matches!(
            stem.as_str(),
            "AUX" | "CON" | "PRN" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
        )
        && !["LPT", "COM"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|s| {
                [
                    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³",
                ]
                .contains(&s)
            })
        })
}
/// Preserve the original timestamp on disk/on export, including legacy clocks
/// and foreign devices. An implausible future time is not a local high-water
/// mark or the newest automatic backup. Always use one "now" per comparison.
pub(crate) fn ordering_ms(time: i64, now: i64) -> Option<i64> {
    const CLOCK_SKEW_MS: i64 = 24 * 60 * 60 * 1000;
    (time >= 0 && time < now.saturating_add(CLOCK_SKEW_MS)).then_some(time)
}
pub(crate) fn next_capture_ms(now: i64, newest: Option<i64>) -> i64 {
    newest
        .and_then(|t| t.checked_add(1))
        .and_then(|t| ordering_ms(t, now))
        .map_or(now, |t| now.max(t))
}
pub fn folded_path(s: &str) -> String {
    s.nfc().case_fold().nfc().collect()
}
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameIdentity {
    pub install_id: String,
    pub set_id: String,
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub bindings: BTreeMap<String, String>,
    pub backend: String,
    pub account: Option<String>,
    pub source: String,
    pub steam_app_id: Option<String>,
    pub container_label: Option<String>,
}
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    /// Old manifests have directory roots; omit the default on the wire.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single_file: bool,
    pub id: String,
    pub root: String,
    pub relative: String,
    pub label: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub location_id: String,
    pub path: String,
    pub object: Option<String>,
    pub size: u64,
}
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    Manual,
    Exit,
    Safety,
    LegacyManual,
    LegacyExit,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: u32,
    pub id: String,
    pub game: GameIdentity,
    pub created_ms: i64,
    pub trigger: Trigger,
    pub locations: Vec<Location>,
    pub entries: Vec<Entry>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub location: Location,
    pub physical: PathBuf,
}
/// Joining "" would append a slash, which is not a valid file pathname.
pub(crate) fn entry_path(root: &std::path::Path, relative: &std::path::Path) -> PathBuf {
    if relative.as_os_str().is_empty() { root.to_owned() } else { root.join(relative) }
}
impl Source {
    pub(crate) fn open_root(&self) -> io::Result<std::fs::File> {
        let fd = crate::scan::open_abs(&self.physical, !self.location.single_file)?;
        let meta = fd.metadata()?;
        if self.location.single_file && !meta.is_file() {
            return Err(invalid("selected save file is no longer a regular file"));
        }
        Ok(fd)
    }
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    Enumerate,
    Hash,
    Write,
    Verify,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    pub files: u64,
    pub bytes: u64,
}
#[derive(Clone, Debug)]
pub struct Outcome {
    pub snapshot: Snapshot,
    pub created: bool,
    pub scanned: u64,
    pub new_bytes: u64,
    pub new_objects: u64,
}
impl Snapshot {
    pub fn validate(&self) -> io::Result<()> {
        if self.version != FORMAT_VERSION
            || !is_id(&self.id)
            || !is_id(&self.game.install_id)
            || !is_id(&self.game.set_id)
        {
            return Err(invalid("unsupported manifest format or invalid UUID"));
        }
        if self.locations.len() > MAX_LOCATIONS
            || self.entries.len() > MAX_ENTRIES
            || self.game.bindings.len() > 256
        {
            return Err(invalid("manifest exceeds limits"));
        }
        let mut ids = BTreeSet::new();
        for l in &self.locations {
            if !is_id(&l.id)
                || !ids.insert(&l.id)
                || l.root.is_empty()
                || !safe_component(&l.root)
                || !portable_relative(&l.relative)
                || (!l.label.is_empty() && !safe_component(&l.label))
            {
                return Err(invalid("invalid or duplicate logical location"));
            }
        }
        let mut keys = BTreeMap::new();
        let mut folded = BTreeSet::new();
        let mut size = 0u64;
        for e in &self.entries {
            if !portable_relative(&e.path){return Err(FilenameIssue::NotPortable(e.path.clone()).into());}
            if !folded.insert((&e.location_id, folded_path(&e.path))) {return Err(FilenameIssue::Ambiguous(e.path.clone()).into());}
            if !ids.contains(&e.location_id)
                || e.size > MAX_FILE_BYTES
                || (e.object.is_none() && e.size != 0)
                || e.object
                    .as_ref()
                    .is_some_and(|h| !is_hash(h))
            {
                return Err(invalid("invalid entry, digest or colliding path"));
            }
            keys.insert((&e.location_id, e.path.as_str()), e.object.is_some());
            size = size
                .checked_add(e.size)
                .ok_or_else(|| invalid("size overflow"))?;
        }
        for loc in &self.locations {
            if keys.get(&(&loc.id, "")) != Some(&loc.single_file) {
                return Err(invalid("missing or mismatched location root"));
            }
        }
        for e in &self.entries {
            if !e.path.is_empty()
                && keys.get(&(&e.location_id, e.path.rsplit_once('/').map_or("", |x| x.0)))
                    != Some(&false)
            {
                return Err(invalid("missing parent directory"));
            }
        }
        Ok(())
    }
}
