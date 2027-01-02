//! Read-only OneDrive Personal archive picker and immutable version reader.
use super::{ArchiveSource, Provider, RemoteObject};
use maltoria_saves::remote::cloud::{
    ArchiveAuthorization, ArchiveHttpResponse, ArchiveRegistration, ArchiveSession,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Range,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const ITEM_FIELDS: &str =
    "id,name,size,file,folder,remoteItem,parentReference,lastModifiedDateTime,eTag";
const MAX_RESPONSE: usize = 1 << 20;
const MAX_CHILDREN: usize = 4096;
const MAX_PAGES: usize = 64;
const MAX_PARTS: usize = 128;
const METADATA_CONCURRENCY: usize = 4;
const SIGNED_URL_TTL: Duration = Duration::from_secs(240);
const ETAG_REVISION_PREFIX: &str = "etag.";

fn invalid(label: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, label)
}

fn etag_revision(etag: &str) -> String {
    format!("{ETAG_REVISION_PREFIX}{:x}", Sha256::digest(etag.as_bytes()))
}

fn is_etag_revision(revision: &str) -> bool {
    revision
        .strip_prefix(ETAG_REVISION_PREFIX)
        .is_some_and(super::digest)
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!-_".contains(&b))
}

fn safe_version(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) struct OneDriveArchivePicker(ArchiveRegistration);
pub(crate) struct OneDriveArchiveAuthorization(ArchiveAuthorization);

impl OneDriveArchivePicker {
    pub(crate) fn configured() -> io::Result<Self> {
        Ok(Self(ArchiveRegistration::onedrive()?))
    }

    pub(crate) fn client_fingerprint(&self) -> String {
        self.0.client_fingerprint()
    }
    pub(crate) fn restore(self, expected: Option<&str>, permit_saved_login: bool) -> io::Result<Option<OneDriveArchive>> {
        let cancel = AtomicBool::new(false);
        self.0
            .restore(expected, permit_saved_login)?
            .map(|session| OneDriveArchive::new(session, &cancel))
            .transpose()
    }
    pub(crate) fn start_with_policy(
        self,
        received: &'static str,
        rejected: &'static str,
        remember: bool,
    ) -> io::Result<OneDriveArchiveAuthorization> {
        Ok(OneDriveArchiveAuthorization(
            self.0
                .start_with_policy(received, rejected, remember, None)?,
        ))
    }
    pub(crate) fn start_for_account(
        self,
        received: &'static str,
        rejected: &'static str,
        remember: bool,
        expected: &str,
    ) -> io::Result<OneDriveArchiveAuthorization> {
        Ok(OneDriveArchiveAuthorization(self.0.start_with_policy(
            received,
            rejected,
            remember,
            Some(expected),
        )?))
    }
}

impl OneDriveArchiveAuthorization {
    pub(crate) fn url(&self) -> &str {
        self.0.url()
    }

    pub(crate) fn finish(self, cancel: &AtomicBool) -> io::Result<OneDriveArchive> {
        let session = OneDriveArchive::new(self.0.complete(cancel)?, cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "OneDrive archive sign-in cancelled",
            ));
        }
        Ok(session)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OneDriveEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) folder: bool,
    pub(crate) length: u64,
}

pub(crate) struct OneDriveArchive {
    transport: Box<dyn Transport>,
    drive: String,
    root: String,
    signed_urls: Mutex<BTreeMap<(String, String), SignedUrl>>,
}

trait Transport: Send + Sync {
    fn remembered(&self) -> bool {
        false
    }
    fn client_fingerprint(&self) -> String {
        String::new()
    }
    fn account(&self) -> &str;
    fn graph_get(&self, url: &str, cap: usize) -> io::Result<ArchiveHttpResponse>;
    fn content_get(&self, url: &str, start: u64, end: u64) -> io::Result<ArchiveHttpResponse>;
}

impl Transport for ArchiveSession {
    fn remembered(&self) -> bool {
        ArchiveSession::remembered(self)
    }
    fn client_fingerprint(&self) -> String {
        ArchiveSession::client_fingerprint(self)
    }
    fn account(&self) -> &str {
        ArchiveSession::account(self)
    }
    fn graph_get(&self, url: &str, cap: usize) -> io::Result<ArchiveHttpResponse> {
        ArchiveSession::graph_get(self, url, cap)
    }
    fn content_get(&self, url: &str, start: u64, end: u64) -> io::Result<ArchiveHttpResponse> {
        ArchiveSession::content_get(self, url, start, end)
    }
}

struct SignedUrl {
    url: String,
    expires: Instant,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParentReference {
    drive_id: Option<String>,
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParentMetadata {
    id: String,
    parent_reference: Option<ParentReference>,
}

impl ParentReference {
    fn id_in_drive(&self, drive: &str) -> Option<&str> {
        (self.drive_id.as_deref() == Some(drive))
            .then_some(self.id.as_deref())
            .flatten()
            .filter(|id| safe_id(id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    name: String,
    size: Option<u64>,
    file: Option<File>,
    folder: Option<serde_json::Value>,
    remote_item: Option<serde_json::Value>,
    parent_reference: Option<ParentReference>,
    last_modified_date_time: Option<String>,
    #[serde(rename = "eTag")]
    etag: Option<String>,
}

#[derive(Deserialize)]
struct File {
    hashes: Option<Hashes>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hashes {
    sha256_hash: Option<String>,
    quick_xor_hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    id: String,
    size: Option<u64>,
    last_modified_date_time: Option<String>,
}

#[derive(Deserialize)]
struct Page<T> {
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

fn check_graph_status(status: u16, retry_after: Option<u64>) -> io::Result<()> {
    if let Some(error) = super::provider_http_error(status, retry_after) {
        return Err(error);
    }
    if matches!(status, 401 | 403) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn decode<T: serde::de::DeserializeOwned>(response: ArchiveHttpResponse) -> io::Result<T> {
    check_graph_status(response.status, response.retry_after)?;
    if response.status != 200 {
        return Err(invalid("OneDrive archive metadata unavailable"));
    }
    serde_json::from_slice(&response.body).map_err(|_| invalid("invalid OneDrive archive metadata"))
}

fn checked_next(base: &str, next: &str) -> Option<String> {
    maltoria_saves::remote::cloud::graph_continuation(&url::Url::parse(base).ok()?, next)
        .ok()
        .map(|u| u.to_string())
}
#[cfg(test)]
fn permitted_next(base: &str, next: &str) -> bool {
    checked_next(base, next).is_some()
}

fn accepted_file(item: &Item, drive: &str) -> bool {
    safe_id(&item.id)
        && super::opaque(&item.name)
        && item.file.is_some()
        && item.folder.is_none()
        && item.remote_item.is_none()
        && item
            .parent_reference
            .as_ref()
            .and_then(|p| p.drive_id.as_deref())
            == Some(drive)
}

fn validated_item_hashes(item: &Item) -> io::Result<(Option<String>, Option<String>)> {
    let hashes = item
        .file
        .as_ref()
        .and_then(|f| f.hashes.as_ref())
        .ok_or_else(|| invalid("OneDrive archive has no source checksum"))?;
    let digest = hashes
        .sha256_hash
        .as_deref()
        .map(str::to_ascii_lowercase);
    let quick_xor = hashes.quick_xor_hash.clone();
    if digest.as_deref().is_some_and(|s| !super::digest(s))
        || quick_xor
            .as_deref()
            .is_some_and(|s| !super::valid_quick_xor(s))
        || (digest.is_none() && quick_xor.is_none())
    {
        return Err(invalid("OneDrive archive has no usable source checksum"));
    }
    Ok((digest, quick_xor))
}

impl OneDriveArchive {
    pub(crate) fn remembered(&self) -> bool {
        self.transport.remembered()
    }
    pub(crate) fn client_fingerprint(&self) -> String {
        self.transport.client_fingerprint()
    }
    pub(crate) fn account(&self) -> &str {
        &self.drive
    }
    pub(crate) fn new(session: ArchiveSession, cancel: &AtomicBool) -> io::Result<Self> {
        Self::with_transport(Box::new(session), cancel)
    }

    fn with_transport(transport: Box<dyn Transport>, cancel: &AtomicBool) -> io::Result<Self> {
        let drive = transport.account().to_owned();
        if !safe_id(&drive) {
            return Err(invalid("invalid OneDrive archive drive"));
        }
        let root_url = format!("{GRAPH}/drives/{drive}/root?$select=id,name,folder");
        let root: Item = super::download_retry::retry_source_op_default(cancel, || {
            decode(transport.graph_get(&root_url, MAX_RESPONSE)?)
        })?;
        if !safe_id(&root.id) || !root.folder.as_ref().is_some_and(|v| v.is_object()) {
            return Err(invalid("invalid OneDrive archive root"));
        }
        Ok(Self {
            transport,
            drive,
            root: root.id,
            signed_urls: Mutex::new(BTreeMap::new()),
        })
    }

    fn url(&self, id: &str) -> io::Result<String> {
        if !safe_id(id) {
            return Err(invalid("invalid OneDrive archive item"));
        }
        Ok(format!("{GRAPH}/drives/{}/items/{id}", self.drive))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, url: &str) -> io::Result<T> {
        decode(self.transport.graph_get(url, MAX_RESPONSE)?)
    }

    /// List only the explicitly opened folder's immediate children. Shortcuts
    /// and shared-drive targets are never traversed.
    pub(crate) fn list(
        &self,
        folder: Option<&str>,
        cancel: &AtomicBool,
    ) -> io::Result<Vec<OneDriveEntry>> {
        super::download_retry::retry_source_op_default(cancel, || self.list_once(folder))
    }

    fn list_once(&self, folder: Option<&str>) -> io::Result<Vec<OneDriveEntry>> {
        let parent = folder.unwrap_or(&self.root);
        let root = format!("{}/children", self.url(parent)?);
        let mut next = format!("{root}?$top=200&$select={ITEM_FIELDS}");
        let mut visited = BTreeSet::new();
        let mut entries = Vec::new();
        let mut count = 0usize;
        for _ in 0..MAX_PAGES {
            if !visited.insert(next.clone()) {
                return Err(invalid("OneDrive archive listing repeated a page"));
            }
            let page: Page<Item> = self.get(&next)?;
            count = count.saturating_add(page.value.len());
            if count > MAX_CHILDREN {
                return Err(invalid("OneDrive archive folder has too many entries"));
            }
            for item in page.value {
                let same_parent = self.parent_id(item.parent_reference.as_ref()) == Some(parent);
                if !same_parent
                    || !safe_id(&item.id)
                    || !super::opaque(&item.name)
                    || item.remote_item.is_some()
                {
                    continue;
                }
                let folder = item.folder.as_ref().is_some_and(|v| v.is_object());
                let is_file = item.file.is_some();
                if folder == is_file || (!folder && item.size.is_none_or(|n| n == 0)) {
                    continue;
                }
                entries.push(OneDriveEntry {
                    id: item.id,
                    name: item.name,
                    folder,
                    length: item.size.unwrap_or(0),
                });
            }
            match page.next {
                Some(url) => {
                    next = checked_next(&root, &url)
                        .ok_or_else(|| invalid("unverified OneDrive continuation"))?
                }
                None => return Ok(entries),
            }
        }
        Err(invalid("OneDrive archive listing exceeds page limit"))
    }

    fn parent_id<'a>(&self, parent: Option<&'a ParentReference>) -> Option<&'a str> {
        parent?.id_in_drive(&self.drive)
    }

    fn parent_key(&self, parent: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(b"maltoria-onedrive-archive-parent-v1:");
        hash.update(self.drive.as_bytes());
        hash.update([0]);
        hash.update(parent.as_bytes());
        format!("{:x}", hash.finalize())
    }

    /// Resolve just the selected IDs in their given order, binding up to
    /// `METADATA_CONCURRENCY` items in parallel while preserving input order
    /// and returning the first validation error in order.
    pub(crate) fn bind_files(
        &self,
        selected_folder: Option<&str>,
        ids: &[String],
        cancel: &AtomicBool,
    ) -> io::Result<Vec<RemoteObject>> {
        let folder = selected_folder.unwrap_or(&self.root);
        if !safe_id(folder)
            || ids.is_empty()
            || ids.len() > MAX_PARTS
            || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
        {
            return Err(invalid("invalid OneDrive archive selection"));
        }
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        let lookup = |id: &String| -> io::Result<RemoteObject> {
            check()?;
            super::download_retry::retry_source_op_default(cancel, || self.bind_one(id, folder))
        };
        let mut objects = Vec::with_capacity(ids.len());
        for batch in ids.chunks(METADATA_CONCURRENCY) {
            if let [id] = batch {
                objects.push(lookup(id)?);
                continue;
            }
            check()?;
            std::thread::scope(|scope| -> io::Result<()> {
                let mut workers = Vec::new();
                for id in &batch[1..] {
                    workers.push(
                        std::thread::Builder::new().spawn_scoped(scope, || lookup(id))?,
                    );
                }
                objects.push(lookup(&batch[0])?);
                for worker in workers {
                    objects.push(
                        worker
                            .join()
                            .map_err(|_| io::Error::other("OneDrive metadata worker failed"))??,
                    );
                }
                Ok(())
            })?;
        }
        check()?;
        Ok(objects)
    }

    fn resolve_version(
        &self,
        base: &str,
        length: u64,
        stamp_time: chrono::DateTime<chrono::FixedOffset>,
    ) -> io::Result<Option<String>> {
        let collection = format!("{base}/versions");
        let mut next = Some(collection.clone());
        let mut seen = BTreeSet::new();
        let mut exact_matches: Vec<String> = Vec::new();
        let mut size_matches: Vec<(String, Option<chrono::DateTime<chrono::FixedOffset>>)> =
            Vec::new();
        let mut total_versions = 0usize;
        while let Some(url) = next.take() {
            if seen.len() >= MAX_PAGES || !seen.insert(url.clone()) {
                return Err(invalid("invalid OneDrive version pagination"));
            }
            let response = self.transport.graph_get(&url, MAX_RESPONSE)?;
            // OneDrive Personal can return 404/405 for /versions on some items;
            // allow eTag+checksum fallback rather than hard-failing binding.
            if matches!(response.status, 404 | 405) {
                return Ok(None);
            }
            let versions: Page<Version> = decode(response)?;
            for v in versions.value {
                total_versions += 1;
                if v.size == Some(length) && safe_version(&v.id) {
                    let parsed = v
                        .last_modified_date_time
                        .as_deref()
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
                    if parsed == Some(stamp_time) {
                        exact_matches.push(v.id.clone());
                    }
                    size_matches.push((v.id, parsed));
                }
            }
            if let Some(link) = versions.next {
                next = Some(
                    checked_next(&collection, &link)
                        .ok_or_else(|| invalid("unexpected OneDrive version continuation"))?,
                );
            }
        }
        if exact_matches.len() == 1 {
            return Ok(exact_matches.pop());
        }
        if exact_matches.is_empty() && size_matches.len() == 1 {
            let (id, parsed) = size_matches.pop().unwrap();
            let close_timestamp = parsed
                .is_none_or(|t| t.signed_duration_since(stamp_time).num_seconds().abs() <= 5);
            if total_versions == 1 || close_timestamp {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn bind_one(&self, id: &str, expected_folder: &str) -> io::Result<RemoteObject> {
        let base = self.url(id)?;
        let item_url = format!("{base}?$select={ITEM_FIELDS}");
        let item: Item = self.get(&item_url)?;
        if !accepted_file(&item, &self.drive) || item.id != id {
            return Err(invalid("OneDrive archive selection differs from its item"));
        }
        let length = item
            .size
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("invalid OneDrive archive length"))?;
        let stamp = item
            .last_modified_date_time
            .as_deref()
            .ok_or_else(|| invalid("OneDrive archive lacks a modification timestamp"))?;
        let etag = item
            .etag
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("OneDrive archive lacks a change token"))?;
        let stamp_time = chrono::DateTime::parse_from_rfc3339(stamp)
            .map_err(|_| invalid("invalid OneDrive modification timestamp"))?;
        let (digest, quick_xor) = validated_item_hashes(&item)?;
        let version_id = self.resolve_version(&base, length, stamp_time)?;
        // Re-read the mutable head so a concurrent change during binding cannot
        // be hidden by a coincidentally identical size.
        let again: Item = self.get(&item_url)?;
        let (again_digest, again_quick_xor) = validated_item_hashes(&again)?;
        if !accepted_file(&again, &self.drive)
            || again.id != id
            || again.name != item.name
            || again.size != Some(length)
            || again.etag.as_deref() != Some(etag)
            || again_digest != digest
            || again_quick_xor != quick_xor
            || again
                .last_modified_date_time
                .as_deref()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                != Some(stamp_time)
        {
            return Err(invalid("OneDrive archive changed during selection"));
        }
        // If /versions did not expose an exact match, fall back safely to an
        // eTag-pinned revision since size, eTag, and source checksum all verified cleanly.
        let revision = version_id.unwrap_or_else(|| etag_revision(etag));
        // A move can leave the size, content timestamp and version unchanged.
        // Do not rebase on the new parent, even if all selected files moved.
        // Leaving the proof absent lets the preview retire only the affected
        // group while still offering the rest of the selected folder.
        let parent_key = (self.parent_id(item.parent_reference.as_ref()) == Some(expected_folder)
            && self.parent_id(again.parent_reference.as_ref()) == Some(expected_folder))
            .then(|| self.parent_key(expected_folder));
        Ok(RemoteObject {
            provider: Provider::OneDrive,
            parent_key,
            account: self.drive.clone(),
            drive: self.drive.clone(),
            item: id.to_owned(),
            revision,
            quick_xor,
            name: item.name,
            length,
            sha256: digest,
        })
    }

    fn version_url(&self, object: &RemoteObject) -> io::Result<String> {
        if object.provider != Provider::OneDrive
            || object.account != self.drive
            || object.drive != self.drive
            || !safe_version(&object.revision)
            || object.length == 0
        {
            return Err(invalid(
                "OneDrive archive belongs to another account or revision",
            ));
        }
        let base = self.url(&object.item)?;
        if is_etag_revision(&object.revision) {
            Ok(base)
        } else {
            Ok(format!("{base}/versions/{}", object.revision))
        }
    }

    fn signed_url(
        &self,
        object: &RemoteObject,
        version_url: &str,
        force: bool,
    ) -> io::Result<String> {
        let key = (object.item.clone(), object.revision.clone());
        let mut cache = self
            .signed_urls
            .lock()
            .map_err(|_| invalid("OneDrive download state unavailable"))?;
        cache.retain(|_, item| item.expires > Instant::now());
        if !force && let Some(value) = cache.get(&key) {
            return Ok(value.url.clone());
        }
        drop(cache);
        let redirect = self
            .transport
            .graph_get(&format!("{version_url}/content"), 4096)?;
        check_graph_status(redirect.status, redirect.retry_after)?;
        let url = redirect
            .location
            .filter(|s| redirect.status == 302 && !s.is_empty())
            .ok_or_else(|| invalid("OneDrive version download unavailable"))?;
        let mut cache = self
            .signed_urls
            .lock()
            .map_err(|_| invalid("OneDrive download state unavailable"))?;
        if cache.len() >= MAX_PARTS {
            cache.clear();
        }
        cache.insert(
            key,
            SignedUrl {
                url: url.clone(),
                expires: Instant::now() + SIGNED_URL_TTL,
            },
        );
        Ok(url)
    }
}

impl ArchiveSource for OneDriveArchive {
    fn refresh(&self, object: &RemoteObject) -> io::Result<RemoteObject> {
        let url = self.version_url(object)?;
        if is_etag_revision(&object.revision) {
            let current: Item = self.get(&format!("{url}?$select={ITEM_FIELDS}"))?;
            let (digest, quick_xor) = validated_item_hashes(&current)
                .map_err(|_| super::download_issue(super::queue::Phase::SourceChanged))?;
            let matches_etag = current
                .etag
                .as_deref()
                .map(etag_revision)
                .as_deref()
                == Some(object.revision.as_str());
            if !accepted_file(&current, &self.drive)
                || current.id != object.item
                || current.size != Some(object.length)
                || !matches_etag
                || digest != object.sha256
                || quick_xor != object.quick_xor
            {
                return Err(super::download_issue(super::queue::Phase::SourceChanged));
            }
            if let Some(expected) = &object.parent_key
                && self
                    .parent_id(current.parent_reference.as_ref())
                    .is_none_or(|parent| self.parent_key(parent) != *expected)
            {
                return Err(super::incomplete_volumes());
            }
            return Ok(object.clone());
        }
        let version: Version = self.get(&url)?;
        if version.id != object.revision || version.size != Some(object.length) {
            return Err(super::download_issue(super::queue::Phase::SourceChanged));
        }
        // Version resources describe immutable bytes, not the head item's
        // current folder. Check the selected item's parent only for a binding
        // that actually pinned the multipart relationship. acquire_batch uses
        // this refresh barrier before reads and again before publishing bytes.
        if let Some(expected) = &object.parent_key {
            let current: ParentMetadata =
                self.get(&format!("{}?$select=id,parentReference", self.url(&object.item)?))?;
            if current.id != object.item
                || self.parent_id(current.parent_reference.as_ref())
                    .is_none_or(|parent| self.parent_key(parent) != *expected)
            {
                return Err(super::incomplete_volumes());
            }
        }
        Ok(object.clone())
    }

    fn read_range(&self, object: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
        let url = self.version_url(object)?;
        if super::checked_range_len(&range, object.length).is_none() {
            return Err(invalid("invalid OneDrive archive range"));
        }
        let signed = self.signed_url(object, &url, false)?;
        let mut response = self
            .transport
            .content_get(&signed, range.start, range.end)?;
        // The signed CDN location can expire or disappear independently of
        // the pinned Graph item. Only a Graph 404/410 proves source failure.
        if matches!(response.status, 401 | 403 | 404 | 410) {
            let fresh = self.signed_url(object, &url, true)?;
            response = self.transport.content_get(&fresh, range.start, range.end)?;
        }
        if !matches!(response.status, 404 | 410)
            && let Some(error) = super::provider_http_error(response.status, response.retry_after)
        {
            return Err(error);
        }
        super::validate_range_response(
            response.status,
            response.content_range.as_deref(),
            response.body.len(),
            &range,
            object.length,
            false,
        )?;
        Ok(response.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Arc;

    #[derive(Default)]
    struct State {
        redirects: usize,
        malformed_range: bool,
        ignored_range: bool,
        cdn_missing: bool,
        stale_version: bool,
        part2_reads: usize,
        part2_moves_on_read: Option<usize>,
        standalone_moved: bool,
        graph_calls: usize,
        transient_graph: usize,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<State>>);
    fn reply(value: Value) -> ArchiveHttpResponse {
        ArchiveHttpResponse {
            retry_after: None,
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
            location: None,
            content_range: None,
        }
    }
    fn item(id: &str, name: &str, parent: &str) -> Value {
        json!({"id":id, "name":name, "size":6, "file":{"hashes":{"quickXorHash":"MIiBDGZAgxoAAAAABgAAAAAAAAA="}}, "parentReference":{"driveId":"drive","id":parent},
            "lastModifiedDateTime":"2026-05-01T08:00:00Z","eTag":"e1"})
    }

    impl Transport for Fake {
        fn account(&self) -> &str {
            "drive"
        }

        fn graph_get(&self, url: &str, _cap: usize) -> io::Result<ArchiveHttpResponse> {
            let target = url.strip_prefix(&format!("{GRAPH}/drives/drive/")).unwrap();
            let (path, params) = target.split_once('?').unwrap_or((target, ""));
            let mut state = self.0.lock().unwrap();
            state.graph_calls += 1;
            if state.transient_graph > 0 {
                state.transient_graph -= 1;
                return Ok(ArchiveHttpResponse {
                    retry_after: None,
                    status: 503,
                    body: Vec::new(),
                    location: None,
                    content_range: None,
                });
            }
            let folder = json!({"id":"folder","name":"Archives", "folder":{},
                "parentReference":{"driveId":"drive","id":"root1"}});
            let archive1 = item("part1", "game.7z.001", "folder");
            let archive2 = item("part2", "game.7z.002", "folder");
            let version = json!({"id":if state.stale_version {"3.0"} else {"2.0"}, "size":6,
                "lastModifiedDateTime":"2026-05-01T10:00:00.000+02:00"});
            match path {
                "root" => Ok(reply(json!({"id":"root1","name":"root","folder":{}}))),
                "items/root1/children" => Ok(reply(json!({"value":[folder]}))),
                "items/folder/children" if params.starts_with("$skiptoken=") => {
                    Ok(reply(json!({"value":[archive2,item("single","extra.zip","folder")]})))
                }
                "items/folder/children" => Ok(reply(json!({"value":[archive1,
                    item("unrelated", "outside.zip", "outside")],
                    "@odata.nextLink":format!("{GRAPH}/drives/drive/items/folder/children?$skiptoken=next")}))),
                "items/part1" => Ok(reply(archive1)),
                "items/part2" => {
                    state.part2_reads += 1;
                    let moved = state.part2_moves_on_read
                        .is_some_and(|n| state.part2_reads >= n);
                    Ok(reply(item("part2", "game.7z.002", if moved {"elsewhere"} else {"folder"})))
                }
                "items/single" => Ok(reply(item(
                    "single", "extra.zip", if state.standalone_moved {"elsewhere"} else {"folder"},
                ))),
                "items/part1/versions" | "items/part2/versions" | "items/single/versions" => {
                    if params.is_empty() {
                        Ok(reply(
                            json!({"value":[{"id":"1.0","size":5}],"@odata.nextLink":format!("{url}?$skiptoken=next")}),
                        ))
                    } else {
                        Ok(reply(json!({"value":[version]})))
                    }
                }
                "items/part1/versions/2.0" | "items/part2/versions/2.0" |
                "items/single/versions/2.0" => Ok(reply(version)),
                "items/part1/versions/2.0/content" | "items/part2/versions/2.0/content" => {
                    state.redirects += 1;
                    Ok(ArchiveHttpResponse {
                        retry_after: None,
                        status: 302,
                        body: vec![],
                        location: Some("https://storage.live.com/signed".into()),
                        content_range: None,
                    })
                }
                _ => Err(invalid("unexpected fixture operation")),
            }
        }

        fn content_get(&self, url: &str, start: u64, end: u64) -> io::Result<ArchiveHttpResponse> {
            assert_eq!(url, "https://storage.live.com/signed");
            let state = self.0.lock().unwrap();
            let data = b"012345";
            let range = if state.malformed_range {
                "bytes 0-5/9".into()
            } else {
                format!("bytes {start}-{}/{}", end - 1, data.len())
            };
            Ok(ArchiveHttpResponse {
                retry_after: None,
                status: if state.cdn_missing { 404 } else if state.ignored_range { 200 } else { 206 },
                body: data[start as usize..end as usize].to_vec(),
                location: None,
                content_range: Some(range),
            })
        }
    }

    #[test]
    fn disappearing_cdn_location_does_not_mark_pinned_source_missing() {
        use super::super::queue::{self, DownloadFailure, Phase};
        let fake = Fake::default();
        let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
        let bound = reader.bind_one("part1", "folder").unwrap();
        fake.0.lock().unwrap().cdn_missing = true;
        let error = reader.read_range(&bound, 0..2).unwrap_err();
        assert_eq!(queue::source_failure(&error), Phase::DownloadFailed(DownloadFailure::Provider));
        assert_eq!(fake.0.lock().unwrap().redirects, 2);
    }

    #[test]
    fn picker_list_and_bind_retry_a_transient_graph_failure() {
        let fake = Fake::default();
        fake.0.lock().unwrap().transient_graph = 1;
        let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
        assert_eq!(fake.0.lock().unwrap().graph_calls, 2);

        fake.0.lock().unwrap().transient_graph = 1;
        let before = fake.0.lock().unwrap().graph_calls;
        let root = reader.list(None, &AtomicBool::new(false)).unwrap();
        assert!(root[0].folder);
        assert!(fake.0.lock().unwrap().graph_calls > before + 1);

        fake.0.lock().unwrap().transient_graph = 1;
        let bound = reader
            .bind_files(Some("folder"), &["part1".into()], &AtomicBool::new(false))
            .unwrap();
        assert_eq!(bound[0].item, "part1");

        // Download refresh stays single-shot; the transfer wrapper owns retries.
        fake.0.lock().unwrap().transient_graph = 1;
        let before = fake.0.lock().unwrap().graph_calls;
        assert!(reader.refresh(&bound[0]).is_err());
        assert_eq!(fake.0.lock().unwrap().graph_calls, before + 1);
    }

    #[test]
    fn picker_list_stops_immediately_when_cancelled_during_backoff() {
        let fake = Fake::default();
        let reader =
            OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false))
                .unwrap();
        // Keep returning 503 so the list path enters the cancellable backoff.
        fake.0.lock().unwrap().transient_graph = usize::MAX;
        let cancel = Arc::new(AtomicBool::new(false));
        let stopper = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            stopper.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let err = reader.list(None, &cancel).unwrap_err();
        handle.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn picker_pins_separate_volume_ids_and_downloads_ordered_versioned_bytes() {
        let fake = Fake::default();
        let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
        let root = reader.list(None, &AtomicBool::new(false)).unwrap();
        assert!(root[0].folder);
        assert_eq!(root[0].name, "Archives");
        let selected = reader.list(Some(&root[0].id), &AtomicBool::new(false)).unwrap();
        assert_eq!(selected.len(), 3);
        assert_eq!(selected[1].name, "game.7z.002");
        assert_eq!(selected[1].length, 6);
        let first = selected[0].id.clone();
        let second = selected[1].id.clone();
        let bound = reader
            .bind_files(Some(&root[0].id), &[second.clone(), first.clone()], &AtomicBool::new(false))
            .unwrap();
        assert_eq!((&bound[0].item, &bound[1].item), (&second, &first));
        assert_eq!(bound[0].revision, "2.0");
        assert!(bound[0].parent_key.is_some() && bound[0].parent_key == bound[1].parent_key);
        assert_eq!(reader.refresh(&bound[0]).unwrap().revision, "2.0");
        assert_eq!(reader.read_range(&bound[0], 0..2).unwrap(), b"01");
        assert_eq!(reader.read_range(&bound[0], 2..6).unwrap(), b"2345");
        assert_eq!(fake.0.lock().unwrap().redirects, 1);
        assert_eq!(reader.read_range(&bound[1], 1..3).unwrap(), b"12");
        assert_eq!(fake.0.lock().unwrap().redirects, 2);
        assert!(reader.bind_files(Some(&root[0].id), &[first.clone(), first], &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn range_never_appends_a_full_or_inexact_response_or_bypasses_binding() {
        let fake = Fake::default();
        let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
        let bound = reader.bind_one("part1", "folder").unwrap();
        fake.0.lock().unwrap().malformed_range = true;
        assert!(reader.read_range(&bound, 0..2).is_err());
        fake.0.lock().unwrap().malformed_range = false;
        fake.0.lock().unwrap().ignored_range = true;
        assert!(reader.read_range(&bound, 0..2).is_err());
        assert!(reader.read_range(&bound, 2..7).is_err());
        fake.0.lock().unwrap().stale_version = true;
        assert!(reader.refresh(&bound).is_err());
        let foreign = RemoteObject {
            account: "other".into(),
            ..bound
        };
        assert!(reader.refresh(&foreign).is_err());
        assert!(reader.read_range(&foreign, 0..2).is_err());
    }


    #[test]
    fn moved_volume_is_not_confirmed_in_browsed_folder() {
        for move_on in [1, 2] {
            let fake = Fake::default();
            let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
            let entries = reader.list(Some("folder"), &AtomicBool::new(false)).unwrap();
            let ids = entries.into_iter().map(|entry| entry.id).collect::<Vec<_>>();
            fake.0.lock().unwrap().part2_moves_on_read = Some(move_on);
            let objects = reader.bind_files(Some("folder"), &ids, &AtomicBool::new(false)).unwrap();
            assert!(objects[0].parent_key.is_some());
            assert!(objects[1].parent_key.is_none());

            let incomplete = super::super::BindingPreview::from_onedrive_folder(objects[..2].to_vec());
            assert!(super::super::is_incomplete_volumes(&incomplete.err().unwrap()));

            let preview = super::super::BindingPreview::from_onedrive_folder(objects).unwrap();
            assert_eq!(preview.unavailable, ["game.7z.001"]);
            assert_eq!(preview.binding.objects().len(), 1);
            let standalone = &preview.binding.objects()[0];
            assert_eq!(standalone.item, "single");
            assert!(standalone.parent_key.is_none());
            fake.0.lock().unwrap().standalone_moved = true;
            assert_eq!(reader.refresh(standalone).unwrap(), *standalone);
        }
    }

    #[test]
    fn version_refresh_rejects_moved_volume_but_keeps_old_standalone_usable() {
        let fake = Fake::default();
        let reader = OneDriveArchive::with_transport(Box::new(fake.clone()), &AtomicBool::new(false)).unwrap();
        let ids = ["part1".to_owned(), "part2".to_owned(), "single".to_owned()];
        let objects = reader.bind_files(Some("folder"), &ids, &AtomicBool::new(false)).unwrap();
        let preview = super::super::BindingPreview::from_onedrive_folder(objects).unwrap();
        let pinned = &preview.binding.objects()[1];
        assert_eq!(reader.refresh(pinned).unwrap(), *pinned);
        fake.0.lock().unwrap().part2_moves_on_read = Some(4);
        let err = reader.refresh(pinned).unwrap_err();
        assert!(super::super::is_incomplete_volumes(&err));

        let mut old_value = serde_json::to_value(&preview.binding.objects()[2]).unwrap();
        old_value.as_object_mut().unwrap().remove("parent_key");
        let old: RemoteObject = serde_json::from_value(old_value).unwrap();
        fake.0.lock().unwrap().standalone_moved = true;
        assert_eq!(reader.refresh(&old).unwrap(), old);
        assert_eq!(fake.0.lock().unwrap().redirects, 0);
    }

    #[test]
    fn continuation_and_version_ids_cannot_escape_the_selected_location() {
        let base = format!("{GRAPH}/drives/drive/items/folder/children");
        assert!(permitted_next(&base, &format!("{base}?$skiptoken=test")));
        assert!(!permitted_next(&base, &format!("{base}/outside?next")));
        assert!(!permitted_next(&base, &format!("{base}?abc#bad")));
        assert!(safe_version("2.0"));
        assert!(!safe_version(".."));
        assert!(!safe_version("2.0/extra"));
        assert!(!safe_id("a%2fb"));
        assert!(safe_version(&etag_revision("etag-1")));
    }

    #[test]
    fn bind_files_overlaps_graph_metadata_and_falls_back_to_etag_when_versions_unmatched() {
        use std::sync::Condvar;
        struct ParallelFallback {
            arrived: Mutex<usize>,
            both: Condvar,
            changed_etag: AtomicBool,
            versions_404: bool,
        }
        impl Transport for ParallelFallback {
            fn account(&self) -> &str { "drive" }
            fn graph_get(&self, url: &str, _cap: usize) -> io::Result<ArchiveHttpResponse> {
                let target = url.strip_prefix(&format!("{GRAPH}/drives/drive/")).unwrap();
                let (path, _) = target.split_once('?').unwrap_or((target, ""));
                match path {
                    "root" => Ok(reply(json!({"id":"root1","name":"root","folder":{}}))),
                    "items/p1" | "items/p2" => {
                        let id = path.strip_prefix("items/").unwrap();
                        if !self.changed_etag.load(Ordering::Acquire) {
                            let mut n = self.arrived.lock().unwrap();
                            *n += 1;
                            if *n >= 2 {
                                self.both.notify_all();
                            } else {
                                let (guard, _) = self.both.wait_timeout_while(
                                    n,
                                    Duration::from_secs(5),
                                    |count| *count < 2,
                                ).unwrap();
                                assert!(*guard >= 2, "bind_files did not overlap Graph lookups");
                            }
                        }
                        let etag = if self.changed_etag.load(Ordering::Acquire) { "e2" } else { "e1" };
                        let name = if id == "p1" { "a.7z.001" } else { "a.7z.002" };
                        Ok(reply(json!({
                            "id": id, "name": name, "size": 6,
                            "file": {"hashes": {"quickXorHash": "MIiBDGZAgxoAAAAABgAAAAAAAAA="}},
                            "parentReference": {"driveId": "drive", "id": "folder"},
                            "lastModifiedDateTime": "2026-05-01T08:00:00Z", "eTag": etag,
                        })))
                    }
                    "items/p1/versions" | "items/p2/versions" => {
                        if self.versions_404 {
                            Ok(ArchiveHttpResponse {
                                retry_after: None, status: 404, body: vec![],
                                location: None, content_range: None,
                            })
                        } else {
                            // Unmatched timestamp and size so /versions cannot match directly.
                            Ok(reply(json!({"value": [{"id": "1.0", "size": 999, "lastModifiedDateTime": "2025-01-01T00:00:00Z"}]})))
                        }
                    }
                    "items/p1/content" | "items/p2/content" => Ok(ArchiveHttpResponse {
                        retry_after: None, status: 302, body: vec![],
                        location: Some("https://storage.live.com/signed".into()), content_range: None,
                    }),
                    _ => Err(invalid("unexpected path")),
                }
            }
            fn content_get(&self, _: &str, start: u64, end: u64) -> io::Result<ArchiveHttpResponse> {
                let data = b"012345";
                Ok(ArchiveHttpResponse {
                    retry_after: None, status: 206,
                    body: data[start as usize..end as usize].to_vec(),
                    location: None,
                    content_range: Some(format!("bytes {start}-{}/{}", end - 1, data.len())),
                })
            }
        }
        for versions_404 in [false, true] {
            let transport = Arc::new(ParallelFallback {
                arrived: Mutex::new(0),
                both: Condvar::new(),
                changed_etag: AtomicBool::new(false),
                versions_404,
            });
            struct Wrapper(Arc<ParallelFallback>);
            impl Transport for Wrapper {
                fn account(&self) -> &str { self.0.account() }
                fn graph_get(&self, url: &str, cap: usize) -> io::Result<ArchiveHttpResponse> {
                    self.0.graph_get(url, cap)
                }
                fn content_get(&self, url: &str, s: u64, e: u64) -> io::Result<ArchiveHttpResponse> {
                    self.0.content_get(url, s, e)
                }
            }
            let reader = OneDriveArchive::with_transport(
                Box::new(Wrapper(transport.clone())),
                &AtomicBool::new(false),
            ).unwrap();
            let bound = reader
                .bind_files(Some("folder"), &["p2".into(), "p1".into()], &AtomicBool::new(false))
                .unwrap();
            // Order preserved despite parallel execution.
            assert_eq!((bound[0].item.as_str(), bound[1].item.as_str()), ("p2", "p1"));
            assert!(is_etag_revision(&bound[0].revision));
            assert_eq!(reader.refresh(&bound[0]).unwrap(), bound[0]);
            assert_eq!(reader.read_range(&bound[0], 0..3).unwrap(), b"012");
            // Head eTag mutation is caught on refresh as SourceChanged.
            transport.changed_etag.store(true, Ordering::Release);
            let err = reader.refresh(&bound[0]).unwrap_err();
            assert_eq!(
                super::super::download_issue_phase(&err),
                Some(super::super::queue::Phase::SourceChanged)
            );
        }
    }
}
