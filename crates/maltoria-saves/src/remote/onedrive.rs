//! OneDrive Personal backend; all Graph paths are anchored to the consented app folder.
use super::cloud::{Response, Session};
use super::{MAX_ITEMS, META, NS, Version, bad, hash_ok, sha};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Mutex,
};
use url::Url;
use uuid::Uuid;

const GRAPH: &str = "https://graph.microsoft.com";
const ITEM_FIELDS: &str = "id,name,parentReference,file,folder,size,remoteItem,cTag,createdDateTime";
const JSON_CAP: usize = 1 << 20;
const PAGE_LIMIT: usize = 1_000;
const COPY_LIMIT: usize = 32;

pub(super) struct OneDrive {
    transport: Box<dyn GraphTransport>,
    anchor: Anchor,
    has_generation: bool,
    cache: Mutex<Cache>,
    pub(super) rate: Option<u64>,
}

#[derive(Default)]
struct Cache {
    tag: String,
    folders: BTreeMap<(String, String), String>,
    // Only single-page (<= 1 MiB) data-shard inventories; never cache history.
    pages: BTreeMap<String, Vec<Item>>,
}

trait GraphTransport: Send + Sync {
    fn api(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response>;

    fn content(&self, url: &Url, cap: usize, rate: Option<u64>) -> io::Result<Response>;
}

impl GraphTransport for Session {
    fn api(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response> {
        self.request(method, url, headers, body, cap, rate)
    }

    fn content(&self, url: &Url, cap: usize, rate: Option<u64>) -> io::Result<Response> {
        self.request_unauthed("GET", url, &[], None, cap, rate)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parent {
    id: Option<String>,
    drive_id: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    #[serde(default)]
    name: String,
    folder: Option<serde_json::Value>,
    file: Option<serde_json::Value>,
    remote_item: Option<serde_json::Value>,
    parent_reference: Option<Parent>,
    size: Option<u64>,
    #[serde(rename = "cTag")]
    ctag: Option<String>,
    #[serde(default)]
    created_date_time: Option<String>,
}

struct Anchor {
    drive: String,
    root: String,
}

#[derive(Deserialize)]
struct Page {
    value: Vec<Item>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_!".contains(&c))
}

fn accepted_item(item: &Item, parent: &str, drive: &str, folder: bool) -> bool {
    item.remote_item.is_none()
        && identifier(&item.id)
        && (if folder {
            item.folder.as_ref().is_some_and(|v| v.is_object()) && item.file.is_none()
        } else {
            item.file.as_ref().is_some_and(|v| v.is_object()) && item.folder.is_none()
        })
        && item
            .parent_reference
            .as_ref()
            .is_some_and(|p| p.drive_id == drive && p.id.as_deref() == Some(parent))
}

fn check_bucket_key(bucket: &str, key: &str) -> io::Result<()> {
    match bucket {
        "data" if hash_ok(key) => Ok(()),
        "history" if Version::parse(key).is_some() => Ok(()),
        _ => Err(bad("invalid OneDrive object key")),
    }
}

fn decode_name(name: &str) -> Option<&str> {
    let (logical, suffix) = name.rsplit_once("--")?;
    let id = Uuid::parse_str(suffix).ok()?;
    (id.get_version_num() == 4 && id.to_string() == suffix).then_some(logical)
}

#[cfg(test)]
fn same_https_root(url: &Url, expected: &str) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.host_str() == Some(expected)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn continuation(link: &str, first: &Url) -> io::Result<Url> {
    super::cloud::graph_continuation(first, link)
}

fn download_url(link: &str) -> io::Result<Url> {
    if link.len() > 16384 || link.chars().any(char::is_control) {
        return Err(bad("invalid OneDrive download location"));
    }
    let url = Url::parse(link).map_err(|_| bad("invalid OneDrive download location"))?;
    if !super::cloud::onedrive_content_origin(&url) {
        return Err(bad("untrusted OneDrive download location"));
    }
    Ok(url)
}

fn parse<T: serde::de::DeserializeOwned>(response: Response) -> io::Result<T> {
    serde_json::from_slice(&response.body).map_err(|_| bad("invalid OneDrive response"))
}

impl OneDrive {
    pub(super) fn new(session: Session, rate: Option<u64>) -> io::Result<Self> {
        Self::with_transport(Box::new(session), rate)
    }

    fn with_transport(transport: Box<dyn GraphTransport>, rate: Option<u64>) -> io::Result<Self> {
        if rate == Some(0) {
            return Err(bad("invalid OneDrive bandwidth limit"));
        }
        let mut url = Url::parse(&format!("{GRAPH}/v1.0/me/drive/special/approot"))
            .expect("static Graph endpoint");
        url.query_pairs_mut().append_pair("$select", ITEM_FIELDS);
        let response = transport.api("GET", &url, &[], None, JSON_CAP, rate)?;
        if response.status != 200 {
            return Err(bad("OneDrive app folder not available"));
        }
        let item: Item = parse(response)?;
        let drive = item
            .parent_reference
            .ok_or_else(|| bad("missing OneDrive drive identity"))?
            .drive_id;
        if item.remote_item.is_some()
            || item.file.is_some()
            || !item.folder.as_ref().is_some_and(|v| v.is_object())
            || !identifier(&item.id)
            || !identifier(&drive)
        {
            return Err(bad("invalid OneDrive app folder identity"));
        }
        Ok(Self {
            transport,
            has_generation: item.ctag.is_some(),
            cache: Mutex::default(),
            anchor: Anchor {
                drive,
                root: item.id,
            },
            rate,
        })
    }

    // OneDrive Personal changes the folder cTag whenever any descendant changes.
    // Never trust an old folder ID alone: recheck the app-root identity and its
    // generation for each logical operation, including readback after a write.
    fn generation(&self) -> io::Result<Option<String>> {
        if !self.has_generation {
            return Ok(None);
        }
        let url = Url::parse("https://graph.microsoft.com/v1.0/me/drive/special/approot?$select=id,folder,remoteItem,parentReference,cTag").unwrap();
        let reply = self.call("GET", &url, None, None, JSON_CAP)?;
        if reply.status != 200 {
            return Err(bad("OneDrive app folder unavailable"));
        }
        let item: Item = parse(reply)?;
        if item.id != self.anchor.root
            || item.remote_item.is_some()
            || !item.folder.is_some_and(|v| v.is_object())
            || !item
                .parent_reference
                .is_some_and(|p| p.drive_id == self.anchor.drive)
        {
            return Err(bad("OneDrive app folder changed"));
        }
        let generation = item
            .ctag
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control));
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| bad("cloud cache unavailable"))?;
        if generation.as_deref() != Some(&cache.tag) {
            *cache = Cache {
                tag: generation.clone().unwrap_or_default(),
                ..Cache::default()
            };
        }
        Ok(generation)
    }

    fn item_url(&self, id: &str, suffix: &str) -> io::Result<Url> {
        debug_assert!(identifier(id));
        Url::parse(&format!(
            "{GRAPH}/v1.0/drives/{}/items/{id}{suffix}",
            self.anchor.drive
        ))
        .map_err(|_| bad("invalid OneDrive object location"))
    }

    fn call(
        &self,
        method: &str,
        url: &Url,
        data: Option<&[u8]>,
        ty: Option<&str>,
        cap: usize,
    ) -> io::Result<Response> {
        let header = ty.map(|ty| [("Content-Type", ty)]);
        self.transport.api(
            method,
            url,
            header.as_ref().map_or(&[], |h| &h[..]),
            data,
            cap,
            self.rate,
        )
    }

    fn folder(
        &self,
        parent: &str,
        name: &str,
        create: bool,
        generation: Option<&str>,
    ) -> io::Result<Option<String>> {
        let key = (parent.to_owned(), name.to_owned());
        if let Some(tag) = generation {
            let cache = self
                .cache
                .lock()
                .map_err(|_| bad("cloud cache unavailable"))?;
            if tag == cache.tag
                && let Some(id) = cache.folders.get(&key)
            {
                return Ok(Some(id.clone()));
            }
        }
        let found = self.lookup_folder(parent, name, create)?;
        if let (Some(tag), Some(id)) = (generation, &found) {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| bad("cloud cache unavailable"))?;
            if tag == cache.tag && cache.folders.len() < 260 {
                cache.folders.insert(key, id.clone());
            }
        }
        Ok(found)
    }

    fn lookup_folder(&self, parent: &str, name: &str, create: bool) -> io::Result<Option<String>> {
        let mut lookup = self.item_url(parent, &format!(":/{name}"))?;
        lookup.query_pairs_mut().append_pair("$select", ITEM_FIELDS);
        let check = |item: Item| -> io::Result<String> {
            if !accepted_item(&item, parent, &self.anchor.drive, true) || item.name != name {
                return Err(bad("OneDrive backup folder identity does not match"));
            }
            Ok(item.id)
        };
        let response = self.call("GET", &lookup, None, None, JSON_CAP)?;
        match response.status {
            200 => return check(parse(response)?).map(Some),
            404 if !create => return Ok(None),
            404 => (),
            _ => return Err(bad("OneDrive backup folder lookup failed")),
        }
        let data = serde_json::to_vec(&serde_json::json!({
            "name": name,
            "folder": {},
            "@microsoft.graph.conflictBehavior": "fail",
        }))
        .map_err(|_| bad("OneDrive folder request could not be encoded"))?;
        let response = self.call(
            "POST",
            &self.item_url(parent, "/children")?,
            Some(&data),
            Some("application/json"),
            JSON_CAP,
        )?;
        match response.status {
            201 => {
                let item: Item = parse(response)?;
                if item.parent_reference.is_some() {
                    return check(item).map(Some);
                }
                // Create responses can omit the parent. Look it up by the
                // pinned parent path and reject a different ID.
                let response = self.call("GET", &lookup, None, None, JSON_CAP)?;
                if response.status != 200 {
                    return Err(bad("OneDrive backup folder readback failed"));
                }
                let id = check(parse(response)?)?;
                if item.id != id {
                    return Err(bad("OneDrive backup folder readback differs"));
                }
                Ok(Some(id))
            }
            409 => {
                let after = self.call("GET", &lookup, None, None, JSON_CAP)?;
                if after.status != 200 {
                    return Err(bad("OneDrive backup folder conflict"));
                }
                check(parse(after)?).map(Some)
            }
            _ => Err(bad("OneDrive backup folder creation failed")),
        }
    }

    fn bucket(
        &self,
        bucket: &str,
        key: Option<&str>,
        create: bool,
        generation: Option<&str>,
    ) -> io::Result<Option<String>> {
        let Some(root) = self.folder(&self.anchor.root, NS, create, generation)? else {
            return Ok(None);
        };
        let Some(parent) = self.folder(&root, bucket, create, generation)? else {
            return Ok(None);
        };
        if let Some(hash) = key.filter(|_| bucket == "data") {
            return self.folder(&parent, &hash[..2], create, generation);
        }
        Ok(Some(parent))
    }

    pub(super) fn init(&self) -> io::Result<()> {
        for bucket in ["data", "history"] {
            self.bucket(bucket, None, true, None)?;
        }
        Ok(())
    }

    fn scan(
        &self,
        parent: &str,
        generation: Option<&str>,
        mut visit: impl FnMut(Item) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(tag) = generation {
            let cache = self
                .cache
                .lock()
                .map_err(|_| bad("cloud cache unavailable"))?;
            let hit = (tag == cache.tag)
                .then(|| cache.pages.get(parent).cloned())
                .flatten();
            drop(cache);
            if let Some(rows) = hit {
                return rows.into_iter().try_for_each(visit);
            }
        }
        let mut first = self.item_url(parent, "/children")?;
        first
            .query_pairs_mut()
            .append_pair("$select", ITEM_FIELDS)
            .append_pair("$top", "200");
        let mut link = first.clone();
        let mut visited_pages = BTreeSet::new();
        let mut total = 0usize;
        for _ in 0..PAGE_LIMIT {
            if !visited_pages.insert(link.clone()) {
                return Err(bad("repeated OneDrive listing page"));
            }
            let response = self.call("GET", &link, None, None, JSON_CAP)?;
            if response.status != 200 {
                return Err(bad("OneDrive listing failed"));
            }
            let page: Page = parse(response)?;
            total = total.saturating_add(page.value.len());
            if total > MAX_ITEMS {
                return Err(bad("OneDrive listing exceeds item limit"));
            }
            if let Some(tag) = generation
                && visited_pages.len() == 1
                && page.next.is_none()
            {
                let mut cache = self
                    .cache
                    .lock()
                    .map_err(|_| bad("cloud cache unavailable"))?;
                if cache.tag == tag && cache.pages.len() < 4 {
                    cache.pages.insert(parent.to_owned(), page.value.clone());
                }
            }
            for item in page.value {
                visit(item)?;
            }
            match page.next {
                Some(next) => link = continuation(&next, &first)?,
                None => return Ok(()),
            }
        }
        Err(bad("OneDrive listing exceeds page limit"))
    }

    fn read(&self, item: &Item, cap: usize) -> io::Result<Vec<u8>> {
        let size = item.size.ok_or_else(|| bad("missing OneDrive file size"))?;
        if size > cap as u64 {
            return Err(bad("OneDrive object exceeds size limit"));
        }
        let response = self.call(
            "GET",
            &self.item_url(&item.id, "/content")?,
            None,
            None,
            cap.max(4096),
        )?;
        let response = match response.status {
            200 => response,
            302 => {
                let url = download_url(
                    response
                        .location
                        .as_deref()
                        .ok_or_else(|| bad("missing OneDrive download location"))?,
                )?;
                self.transport.content(&url, cap, self.rate)?
            }
            _ => return Err(bad("OneDrive content request failed")),
        };
        if response.status != 200 || response.body.len() as u64 != size || response.body.len() > cap
        {
            return Err(bad("OneDrive download was incomplete"));
        }
        Ok(response.body)
    }

    pub(super) fn get(&self, bucket: &str, key: &str, cap: usize) -> io::Result<Option<Vec<u8>>> {
        let expected = if bucket == "history" {
            Version::parse(key)
                .ok_or_else(|| bad("invalid OneDrive receipt key"))?
                .digest
        } else {
            key.to_owned()
        };
        let mut found: Option<Vec<u8>> = None;
        self.visit(bucket, key, |item| {
            let bytes = self.read(item, cap)?;
            if sha(&bytes) != expected || found.as_ref().is_some_and(|prior| *prior != bytes) {
                return Err(bad("OneDrive immutable object differs"));
            }
            found = Some(bytes);
            Ok(())
        })?;
        Ok(found)
    }

    pub(super) fn contains_block(&self, key: &str, bytes: &[u8]) -> io::Result<bool> {
        self.visit("data", key, |item| {
            let digest = item.file.as_ref()
                .and_then(|f| f.pointer("/hashes/sha256Hash"))
                .and_then(|v| v.as_str());
            if let (Some(size), Some(hash)) = (item.size, digest) {
                if size != bytes.len() as u64 || !hash.eq_ignore_ascii_case(key) {
                    return Err(bad("OneDrive block metadata mismatch"));
                }
            } else if self.read(item, bytes.len())? != bytes {
                return Err(bad("OneDrive immutable object differs"));
            }
            Ok(())
        })
    }

    fn visit(&self, bucket: &str, key: &str, mut check: impl FnMut(&Item) -> io::Result<()>) -> io::Result<bool> {
        check_bucket_key(bucket, key)?;
        let generation = self.generation()?;
        let Some(parent) = self.bucket(bucket, Some(key), false, generation.as_deref())? else {
            return Ok(false);
        };
        let mut copies = 0;
        self.scan(
            &parent,
            generation.as_deref().filter(|_| bucket == "data"),
            |item| {
                if decode_name(&item.name) != Some(key) {
                    return Ok(());
                }
                copies += 1;
                if copies > COPY_LIMIT || !accepted_item(&item, &parent, &self.anchor.drive, false)
                {
                    return Err(bad("invalid OneDrive backup object identity"));
                }
                check(&item)
            },
        )?;
        Ok(copies != 0)
    }

    pub(super) fn put(&self, bucket: &str, key: &str, data: &[u8]) -> io::Result<()> {
        check_bucket_key(bucket, key)?;
        if data.len() > META {
            return Err(bad("OneDrive upload exceeds size limit"));
        }
        let digest = sha(data);
        if (bucket == "data" && key != digest)
            || (bucket == "history" && Version::parse(key).is_none_or(|v| v.digest != digest))
        {
            return Err(bad("invalid OneDrive upload content digest"));
        }
        let generation = self.generation()?;
        let parent = self
            .bucket(bucket, Some(key), true, generation.as_deref())?
            .ok_or_else(|| bad("missing OneDrive backup folder"))?;
        // Small PUT is an upsert. A fresh random suffix ensures no client ever
        // targets another client's existing physical file. Reads verify and
        // reconcile concurrent equal copies under their shared logical key.
        let name = format!("{key}--{}", Uuid::new_v4());
        let mut url = self.item_url(&parent, &format!(":/{name}:/content"))?;
        url.query_pairs_mut()
            .append_pair("@microsoft.graph.conflictBehavior", "fail");
        let response = self.transport.api(
            "PUT",
            &url,
            &[
                ("Content-Type", "application/octet-stream"),
                ("If-None-Match", "*"),
            ],
            Some(data),
            JSON_CAP,
            self.rate,
        )?;
        if response.status != 201 {
            return Err(bad("OneDrive immutable upload did not create a new file"));
        }
        let mut item: Item = parse(response)?;
        if item.parent_reference.is_none() && identifier(&item.id) {
            let mut url = self.item_url(&item.id, "")?;
            url.query_pairs_mut().append_pair("$select", ITEM_FIELDS);
            let metadata = self.call("GET", &url, None, None, JSON_CAP)?;
            if metadata.status != 200 {
                return Err(bad("OneDrive upload metadata readback failed"));
            }
            let previous_id = item.id;
            item = parse(metadata)?;
            if item.id != previous_id {
                return Err(bad("OneDrive upload metadata readback differs"));
            }
        }
        if !accepted_item(&item, &parent, &self.anchor.drive, false)
            || item.name != name
            || item.size != Some(data.len() as u64)
        {
            return Err(bad("OneDrive upload receipt does not match the object"));
        }
        // Invalidate the cached shard listing so immediate logical-key readback
        // cannot observe a stale pre-upload page while approot cTag catches up.
        if let Ok(mut cache) = self.cache.lock() {
            cache.pages.remove(&parent);
        }
        // Common Remote::put performs the independent logical-key readback.
        Ok(())
    }

    pub(super) fn versions(&self) -> io::Result<Vec<Version>> {
        let Some(parent) = self.bucket("history", None, false, None)? else {
            return Ok(vec![]);
        };
        let mut versions = Vec::new();
        self.scan(&parent, None, |item| {
            if let Some(v) = decode_name(&item.name).and_then(Version::parse) {
                if !accepted_item(&item, &parent, &self.anchor.drive, false) {
                    return Err(bad("invalid OneDrive history object identity"));
                }
                versions.push(v);
            }
            Ok(())
        })?;
        Ok(versions)
    }

    pub(super) fn list_bucket(&self, bucket: &str) -> io::Result<Vec<super::RemoteObject>> {
        if !matches!(bucket, "data" | "history") {
            return Err(bad("invalid OneDrive object key"));
        }
        let Some(parent) = self.bucket(bucket, None, false, None)? else {
            return Ok(vec![]);
        };
        let mut grouped = BTreeMap::<String, (u64, i64)>::new();
        let mut ingest = |parent: &str, item: Item| -> io::Result<()> {
            let Some(key) = decode_name(&item.name) else {
                return Ok(());
            };
            if (bucket == "data" && !hash_ok(key))
                || (bucket == "history" && Version::parse(key).is_none())
            {
                return Ok(());
            }
            if !accepted_item(&item, parent, &self.anchor.drive, false) {
                return Err(bad("invalid OneDrive backup object identity"));
            }
            let size = item.size.ok_or_else(|| bad("missing OneDrive file size"))?;
            let created_ms = item
                .created_date_time
                .as_deref()
                .and_then(super::parse_created_ms)
                .unwrap_or(i64::MAX);
            grouped
                .entry(key.to_owned())
                .and_modify(|(prev_size, prev_created)| {
                    if *prev_size != size {
                        *prev_size = u64::MAX;
                    }
                    *prev_created = (*prev_created).max(created_ms);
                })
                .or_insert((size, created_ms));
            Ok(())
        };
        if bucket == "history" {
            self.scan(&parent, None, |item| ingest(&parent, item))?;
        } else {
            let mut shards = Vec::new();
            self.scan(&parent, None, |item| {
                if item.folder.as_ref().is_some_and(|v| v.is_object())
                    && item.file.is_none()
                    && item.name.len() == 2
                    && item.name.bytes().all(|c| c.is_ascii_hexdigit())
                    && identifier(&item.id)
                {
                    shards.push(item.id);
                }
                Ok(())
            })?;
            for shard in shards {
                self.scan(&shard, None, |item| ingest(&shard, item))?;
            }
        }
        let mut out = Vec::new();
        for (key, (size, created_ms)) in grouped {
            if size == u64::MAX {
                return Err(bad("OneDrive immutable object differs"));
            }
            out.push(super::RemoteObject {
                key,
                size,
                created_ms,
            });
        }
        Ok(out)
    }

    pub(super) fn delete(&self, bucket: &str, key: &str) -> io::Result<()> {
        check_bucket_key(bucket, key)?;
        let generation = self.generation()?;
        let Some(parent) = self.bucket(bucket, Some(key), false, generation.as_deref())? else {
            return Ok(());
        };
        let mut ids = Vec::new();
        self.scan(&parent, None, |item| {
            if decode_name(&item.name) != Some(key) {
                return Ok(());
            }
            if !accepted_item(&item, &parent, &self.anchor.drive, false) {
                return Err(bad("invalid OneDrive backup object identity"));
            }
            ids.push(item.id);
            Ok(())
        })?;
        for id in ids {
            let response = self.call("DELETE", &self.item_url(&id, "")?, None, None, JSON_CAP)?;
            if !matches!(response.status, 200 | 204 | 404) {
                return Err(bad("OneDrive delete failed"));
            }
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.pages.remove(&parent);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Fixture {
        files: std::collections::BTreeMap<String, (Value, Vec<u8>)>,
        deny_listing: bool,
        ctag: Option<u64>,
        list_requests: usize,
        folder_requests: usize,
    }

    fn reply(status: u16, data: Value) -> Response {
        Response {
            status,
            body: serde_json::to_vec(&data).unwrap(),
            location: None,
            upload_range: None,
            retry_after: None,
        }
    }

    fn folder_meta(id: &str, name: &str, parent: &str) -> Value {
        json!({"id": id, "name": name, "folder": {},
            "parentReference": {"driveId":"drive", "id":parent}})
    }

    struct Fake(Arc<Mutex<Fixture>>);
    impl GraphTransport for Fake {
        fn api(
            &self,
            method: &str,
            url: &Url,
            headers: &[(&str, &str)],
            body: Option<&[u8]>,
            _cap: usize,
            _rate: Option<u64>,
        ) -> io::Result<Response> {
            assert!(same_https_root(url, "graph.microsoft.com"));
            let path = url.path();
            if path == "/v1.0/me/drive/special/approot" {
                let mut info = folder_meta("app", "Maltoria", "root");
                if let Some(tag) = self.0.lock().unwrap().ctag {
                    info["cTag"] = json!(tag.to_string());
                }
                return Ok(reply(200, info));
            }
            let entry = path.strip_prefix("/v1.0/drives/drive/items/").unwrap();
            let mut state = self.0.lock().unwrap();
            let mut response = reply(404, json!({}));
            if let Some((parent, name)) = entry.split_once(":/") {
                if method == "GET" {
                    state.folder_requests += 1;
                    let id = match (parent, name) {
                        ("app", NS) => "backup",
                        ("backup", "history") => "history",
                        ("backup", "data") => "data",
                        ("data", _) => "shard",
                        _ => return Ok(response),
                    };
                    response = reply(200, folder_meta(id, name, parent));
                } else if method == "PUT" {
                    assert!(headers.contains(&("If-None-Match", "*")));
                    let name = name.strip_suffix(":/content").unwrap();
                    assert!(decode_name(name).is_some());
                    let id = format!("new-file-{}", state.files.len());
                    let body = body.unwrap();
                    let meta = json!({"id": &id, "name": name, "file":{}, "size": body.len(),
                        "createdDateTime": "2000-01-01T00:00:00Z",
                        "parentReference": {"driveId":"drive", "id": parent}});
                    state.files.insert(id, (meta.clone(), body.to_vec()));
                    let mut partial = meta;
                    partial.as_object_mut().unwrap().remove("parentReference");
                    response = reply(201, partial);
                } else {
                    return Err(bad("unrecognized fixture method"));
                }
            } else if let Some(parent) = entry.strip_suffix("/children") {
                assert_eq!(method, "GET");
                state.list_requests += 1;
                if state.deny_listing {
                    return Ok(reply(403, json!({})));
                }
                let mut matches: Vec<_> = state
                    .files
                    .values()
                    .filter_map(|(item, _)| {
                        (item["parentReference"]["id"] == parent).then_some(item.clone())
                    })
                    .collect();
                if parent == "data" && matches.is_empty() && state.files.values().any(|(item, _)| {
                    item["parentReference"]["id"] == "shard"
                }) {
                    matches.push(folder_meta("shard", "aa", "data"));
                }
                response = reply(200, json!({"value": matches}));
            } else if method == "DELETE" {
                if state.files.remove(entry).is_some() {
                    response = reply(204, json!({}));
                }
            } else if let Some(id) = entry.strip_suffix("/content") {
                assert_eq!(method, "GET");
                if state.files.contains_key(id) {
                    response = Response {
                        status: 302,
                        body: vec![],
                        location: Some(format!("https://storage.live.com/{id}")),
                        upload_range: None,
                        retry_after: None,
                    };
                }
            } else if let Some((meta, _)) = state.files.get(entry) {
                assert_eq!(method, "GET");
                response = reply(200, meta.clone());
            }
            Ok(response)
        }

        fn content(&self, url: &Url, cap: usize, _rate: Option<u64>) -> io::Result<Response> {
            assert_eq!(url.host_str(), Some("storage.live.com"));
            let state = self.0.lock().unwrap();
            let data = &state.files[url.path().trim_start_matches('/')].1;
            assert!(data.len() <= cap);
            Ok(Response {
                status: 200,
                body: data.clone(),
                location: None,
                upload_range: None,
                retry_after: None,
            })
        }
    }

    #[test]
    fn existing_block_with_provider_hash_needs_no_content_request() {
        let state = Arc::new(Mutex::new(Fixture::default()));
        let store = OneDrive::with_transport(Box::new(Fake(state.clone())), None).unwrap();
        store.init().unwrap();
        let data = b"unchanged save";
        let key = sha(data);
        store.put("data", &key, data).unwrap();
        for (item, body) in state.lock().unwrap().files.values_mut() {
            item["file"]["hashes"]["sha256Hash"] = json!(key);
            // A media read would now fail validation.
            body.clear();
        }
        let client = OneDrive::with_transport(Box::new(Fake(state)), None).unwrap();
        assert!(client.contains_block(&key, data).unwrap());
        assert!(client.get("data", &key, data.len()).is_err());
    }

    #[test]
    fn fixture_roundtrip_preserves_account_namespace_and_immutable_reads() {
        let state = Arc::new(Mutex::new(Fixture::default()));
        let store = OneDrive::with_transport(Box::new(Fake(state.clone())), Some(4_000)).unwrap();
        store.init().unwrap();
        let data = b"actual content bytes";
        let key = sha(data);
        assert!(store.get("data", &key, data.len()).unwrap().is_none());
        assert!(store.put("data", &key, b"other bytes").is_err());
        store.put("data", &key, data).unwrap();
        store.put("data", &key, data).unwrap();
        assert_eq!(state.lock().unwrap().files.len(), 2);
        assert_eq!(
            store.get("data", &key, data.len()).unwrap().as_deref(),
            Some(data.as_slice())
        );
        assert!(store.get("data", &key, data.len() - 1).is_err());
        let v = Version {
            format: 1,
            created_ms: 1,
            device: Uuid::new_v4().to_string(),
            digest: key.clone(),
        };
        let receipt = v.name().unwrap();
        store.put("history", &receipt, data).unwrap();
        assert_eq!(store.versions().unwrap(), vec![v]);
        assert_eq!(
            store
                .get("history", &receipt, data.len())
                .unwrap()
                .as_deref(),
            Some(data.as_slice())
        );
        state.lock().unwrap().files.get_mut("new-file-1").unwrap().1[0] ^= 1;
        assert!(store.get("data", &key, data.len()).is_err());
        state.lock().unwrap().deny_listing = true;
        assert!(store.get("data", &sha(b"not present"), data.len()).is_err());
    }

    #[test]
    fn cached_shard_requires_unchanged_approot_generation() {
        let state = Arc::new(Mutex::new(Fixture {
            ctag: Some(1),
            ..Fixture::default()
        }));
        let store = OneDrive::with_transport(Box::new(Fake(state.clone())), None).unwrap();
        let data = b"regular fixture";
        let key = sha(data);
        for _ in 0..2 {
            assert!(store.get("data", &key, 64).unwrap().is_none());
        }
        {
            let s = state.lock().unwrap();
            assert_eq!((s.list_requests, s.folder_requests), (1, 3));
        }
        store.put("data", &key, data).unwrap();
        state.lock().unwrap().ctag = Some(2);
        assert_eq!(
            store.get("data", &key, 64).unwrap().as_deref(),
            Some(data.as_slice())
        );
        let s = state.lock().unwrap();
        assert_eq!((s.list_requests, s.folder_requests), (2, 6));
    }

    #[test]
    fn logical_keys_are_canonical_and_never_paths() {
        let digest = "ab".repeat(32);
        let logical_receipt = format!("1_{}_{digest}", Uuid::new_v4());
        assert!(check_bucket_key("data", &digest).is_ok());
        assert!(check_bucket_key("history", &logical_receipt).is_ok());
        assert!(check_bucket_key("history", "../unexpected").is_err());
        assert!(check_bucket_key("unknown", &digest).is_err());
        let name = format!("{logical_receipt}--{}", Uuid::new_v4());
        assert_eq!(decode_name(&name), Some(&*logical_receipt));
        assert_eq!(decode_name("object--not-an-id"), None);
    }

    #[test]
    fn continuation_never_changes_address_or_collection() {
        let first =
            Url::parse("https://graph.microsoft.com/v1.0/drives/a/items/b/children?$top=200")
                .unwrap();
        for invalid in [
            "https://graph.microsoft.com.other.test/v1.0/drives/a/items/b/children?next=x",
            "https://graph.microsoft.com/v1.0/drives/x/items/b/children?next=x",
            "https://graph.microsoft.com:8443/v1.0/drives/a/items/b/children?next=x",
            "https://user@graph.microsoft.com/v1.0/drives/a/items/b/children?next=x",
            "https://graph.microsoft.com/v1.0/drives/a/items/b/children?next=x#y",
        ] {
            assert!(continuation(invalid, &first).is_err());
        }
        assert!(
            continuation(
                "https://graph.microsoft.com/v1.0/drives/a/items/b/children?$skiptoken=opaque",
                &first
            )
            .is_ok()
        );
    }

    #[test]
    fn continuation_preserves_opaque_cursor_when_graph_escapes_an_item_id() {
        let base =
            Url::parse("https://graph.microsoft.com/v1.0/drives/d!0/items/a!b/children").unwrap();
        let next = "https://graph.microsoft.com/v1.0/drives/d%210/items/a%21b/children?$skiptoken=A%2BB%2F0";
        let result = continuation(next, &base).unwrap();
        assert_eq!(result.path(), base.path());
        assert_eq!(result.query(), Some("$skiptoken=A%2BB%2F0"));
    }

    #[test]
    fn download_only_accepts_documented_consumer_storage_hosts() {
        for invalid in [
            "https://files.1drv.com.other.test/download",
            "https://files.1drv.com@other.test/download",
            "https://unrelated.1drv.com/download",
            "https://evil@files.1drv.com/download",
            "https://files.1drv.com:8443/download",
            "http://files.1drv.com/download",
        ] {
            assert!(download_url(invalid).is_err());
        }
        assert!(download_url("https://example.files.1drv.com/download?opaque=1").is_ok());
        assert!(download_url("https://storage.live.com/download").is_ok());
        assert!(download_url("https://my.microsoftpersonalcontent.com/download").is_ok());
        assert!(
            download_url("https://my.microsoftpersonalcontent.com.other.test/download").is_err()
        );
    }

    #[test]
    fn metadata_must_prove_drive_parent_and_file_facet() {
        let mut item: Item = serde_json::from_str(r#"{"id":"a!b","name":"x","file":{},"parentReference":{"driveId":"drive","id":"parent"},"size":2}"#).unwrap();
        assert!(accepted_item(&item, "parent", "drive", false));
        assert!(!accepted_item(&item, "other", "drive", false));
        assert!(!accepted_item(&item, "parent", "other", false));
        assert!(!accepted_item(&item, "parent", "drive", true));
        item.remote_item = Some(serde_json::json!({}));
        assert!(!accepted_item(&item, "parent", "drive", false));
    }

    #[test]
    fn onedrive_gc_keeps_reachable_objects_and_honors_grace() {
        use super::super::{Remote, Transport};
        use crate::{Entry, GameIdentity, Location, Repository, Snapshot, Trigger};

        let temp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let repo = Repository::open(temp.path().join("source")).unwrap();
        let id = || Uuid::new_v4().to_string();
        let make = |body: &[u8]| {
            let object = sha(body);
            let location = Location {
                single_file: false,
                id: id(),
                root: "custom".into(),
                relative: String::new(),
                label: "Fixture".into(),
            };
            let snapshot = Snapshot {
                version: 1,
                id: id(),
                created_ms: 42,
                trigger: Trigger::Manual,
                game: GameIdentity {
                    install_id: id(),
                    set_id: id(),
                    title: "Fixture".into(),
                    source: "native".into(),
                    backend: "native".into(),
                    ..Default::default()
                },
                entries: vec![
                    Entry {
                        location_id: location.id.clone(),
                        path: String::new(),
                        object: None,
                        size: 0,
                    },
                    Entry {
                        location_id: location.id.clone(),
                        path: "sample.sav".into(),
                        object: Some(object.clone()),
                        size: body.len() as u64,
                    },
                ],
                locations: vec![location],
            };
            let guard = repo.lock().unwrap();
            guard
                .put_object(&body[..], &object, body.len() as u64)
                .unwrap();
            guard.publish_snapshot(&snapshot).unwrap();
            snapshot
        };
        let first = make(b"onedrive-first-save");
        let second = make(b"onedrive-second-save");
        let state = Arc::new(Mutex::new(Fixture::default()));
        let remote = Remote {
            inner: Transport::OneDrive(
                OneDrive::with_transport(Box::new(Fake(state.clone())), None).unwrap(),
            ),
        };
        let device = id();
        let v1 = remote
            .publish(&repo, &device, std::slice::from_ref(&first.id))
            .unwrap();
        let v2 = remote
            .publish(&repo, &device, std::slice::from_ref(&second.id))
            .unwrap();
        let before = remote.usage().unwrap();
        assert_eq!(before.history, 2);

        for (item, _) in state.lock().unwrap().files.values_mut() {
            item["createdDateTime"] = json!("2099-01-01T00:00:00Z");
        }
        let keep = vec![v2.clone()];
        let recent = remote.preview_gc(&keep).unwrap();
        assert!(recent.reclaim_objects.is_empty());
        assert!(recent.withheld_recent > 0);

        for (item, _) in state.lock().unwrap().files.values_mut() {
            item["createdDateTime"] = json!("2000-01-01T00:00:00Z");
        }
        let preview = remote.preview_gc(&keep).unwrap();
        assert!(!preview.reclaim_objects.is_empty());
        remote.apply_gc(&[v1], &preview).unwrap();
        assert_eq!(remote.versions().unwrap(), vec![v2.clone()]);
        assert!(remote.usage().unwrap().data_bytes < before.data_bytes);
        let reader = Repository::open(temp.path().join("target")).unwrap();
        assert_eq!(
            remote.retrieve(&reader, &v2).unwrap(),
            vec![second.id.clone()]
        );
        let store = OneDrive::with_transport(Box::new(Fake(state)), None).unwrap();
        assert!(store.delete("data", "../unexpected").is_err());
    }
}
