//! Google Drive's private appDataFolder, not the user's ordinary drive.
use super::cloud::{Provider, Response, Session};
use super::{CHUNK, MAX_ITEMS, META, NS, Version, bad, hash_ok, sha};
use serde::Deserialize;
use std::{collections::BTreeSet, io, sync::Mutex};
use url::Url;
use uuid::Uuid;

const ORIGIN: &str = "https://www.googleapis.com";
const FILES: &str = "/drive/v3/files";
const UPLOAD: &str = "/upload/drive/v3/files";
const SPACE: &str = "appDataFolder";
const BINARY: &str = "application/octet-stream";
const FIELDS: &str = "id,name,size,spaces,trashed,mimeType";
const LIST_CAP: usize = 512 * 1024;
const CONTROL_CAP: usize = 64 * 1024;
const MAX_REPLICAS: usize = 8;
const MAX_PAGES: usize = 1024;

trait Http: Send + Sync {
    fn request(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response>;
}
impl Http for Session {
    fn request(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response> {
        Session::request(self, method, url, headers, body, cap, rate)
    }
}

pub(super) struct GoogleDrive {
    http: Box<dyn Http>,
    pub(super) rate: Option<u64>,
    // Drive's search index can lag a verified creation. Only retain the last
    // read-back ID for this account/session, never a durable name-to-ID cache.
    recent: Mutex<Option<(String, String)>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRow {
    id: String,
    name: String,
    size: String,
    spaces: Vec<String>,
    trashed: bool,
    mime_type: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    files: Vec<FileRow>,
    #[serde(default)]
    incomplete_search: bool,
    next_page_token: Option<String>,
}

fn endpoint(path: &str) -> Url {
    Url::parse(ORIGIN).unwrap().join(path).unwrap()
}
fn file_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn item_url(id: &str) -> io::Result<Url> {
    if !file_id(id) {
        return Err(bad("invalid Google Drive item ID"));
    }
    Ok(endpoint(&format!("{FILES}/{id}")))
}
fn remote_name(bucket: &str, key: &str) -> io::Result<(String, String)> {
    let digest = match bucket {
        "data" if hash_ok(key) => key.to_owned(),
        "history" => {
            Version::parse(key)
                .ok_or_else(|| bad("invalid Google Drive receipt key"))?
                .digest
        }
        _ => return Err(bad("invalid Google Drive object key")),
    };
    Ok((format!("{NS}--{bucket}--{key}"), digest))
}
fn verify_row(row: &FileRow, name: &str) -> io::Result<usize> {
    if !file_id(&row.id)
        || row.name != name
        || row.trashed
        || row.mime_type != BINARY
        || row.spaces.as_slice() != [SPACE]
    {
        return Err(bad("Google Drive object bound to unexpected metadata"));
    }
    row.size
        .parse::<usize>()
        .map_err(|_| bad("invalid Google Drive object size"))
}
fn response_error(status: u16) -> io::Error {
    match status {
        401 | 403 => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Google Drive backup access denied",
        ),
        429 => io::Error::new(
            io::ErrorKind::WouldBlock,
            "Google Drive backup rate limited",
        ),
        _ => bad("Google Drive backup request failed"),
    }
}

impl GoogleDrive {
    pub(super) fn new(session: Session, rate: Option<u64>) -> io::Result<Self> {
        if session.provider() != Provider::GoogleDrive {
            return Err(bad("unexpected account provider for Google Drive backup"));
        }
        Self::with_http(session, rate)
    }

    fn with_http(http: impl Http + 'static, rate: Option<u64>) -> io::Result<Self> {
        if rate == Some(0) {
            return Err(bad("invalid Google Drive transfer rate"));
        }
        Ok(Self {
            http: Box::new(http),
            rate,
            recent: Mutex::new(None),
        })
    }

    pub(super) fn init(&self) -> io::Result<()> {
        // appDataFolder is managed by Drive; opening the backup requires no
        // creation of a user-visible folder.
        Ok(())
    }

    fn list(&self, term: &str, limit: usize) -> io::Result<Vec<FileRow>> {
        let mut list = endpoint(FILES);
        list.query_pairs_mut()
            .append_pair("spaces", SPACE)
            .append_pair("q", term)
            .append_pair("pageSize", "100")
            .append_pair(
                "fields",
                &format!("nextPageToken,incompleteSearch,files({FIELDS})"),
            );
        let mut url = list.clone();
        let mut page_tokens = BTreeSet::new();
        let mut rows = Vec::new();
        for _ in 0..MAX_PAGES {
            let response = self.http.request("GET", &url, &[], None, LIST_CAP, None)?;
            if response.status != 200 {
                return Err(response_error(response.status));
            }
            let page: Page = serde_json::from_slice(&response.body)?;
            if page.incomplete_search
                || page.files.len() > 100
                || rows.len() + page.files.len() > limit
            {
                return Err(bad("incomplete or oversized Google Drive listing"));
            }
            rows.extend(page.files);
            match page.next_page_token {
                None => return Ok(rows),
                Some(token) => {
                    if token.is_empty()
                        || token.len() > 2048
                        || token.chars().any(char::is_control)
                        || !page_tokens.insert(token.clone())
                    {
                        return Err(bad("invalid Google Drive page token"));
                    }
                    url = list.clone();
                    url.query_pairs_mut().append_pair("pageToken", &token);
                }
            }
        }
        Err(bad("Google Drive listing exceeds page limit"))
    }

    fn media(&self, row: &FileRow, name: &str, digest: &str, cap: usize) -> io::Result<Vec<u8>> {
        let size = verify_row(row, name)?;
        if size > cap {
            return Err(bad("Google Drive object exceeds size limit"));
        }
        let mut url = item_url(&row.id)?;
        url.query_pairs_mut().append_pair("alt", "media");
        let response = self.http.request("GET", &url, &[], None, size, self.rate)?;
        if response.status != 200 {
            return Err(response_error(response.status));
        }
        if response.body.len() != size || sha(&response.body) != digest {
            return Err(bad("Google Drive object digest/length mismatch"));
        }
        Ok(response.body)
    }

    fn row_by_id(&self, id: &str) -> io::Result<Option<FileRow>> {
        let mut url = item_url(id)?;
        url.query_pairs_mut().append_pair("fields", FIELDS);
        let response = self
            .http
            .request("GET", &url, &[], None, CONTROL_CAP, None)?;
        match response.status {
            404 => Ok(None),
            200 => {
                let row: FileRow = serde_json::from_slice(&response.body)?;
                if row.id != id {
                    return Err(bad("Google Drive returned a different object ID"));
                }
                Ok(Some(row))
            }
            code => Err(response_error(code)),
        }
    }

    pub(super) fn get(&self, bucket: &str, key: &str, cap: usize) -> io::Result<Option<Vec<u8>>> {
        let (name, digest) = remote_name(bucket, key)?;
        // The name is composed exclusively of trusted delimiters and a validated
        // hash or receipt: no arbitrary user-supplied Drive query fragment.
        let mut rows = self.list(
            &format!("trashed = false and name = '{name}'"),
            MAX_REPLICAS,
        )?;
        let recent = self
            .recent
            .lock()
            .map_err(|_| bad("Google Drive session state unavailable"))?
            .clone();
        if let Some((recent_name, id)) = recent
            && recent_name == name
            && !rows.iter().any(|row| row.id == id)
        {
            if rows.len() == MAX_REPLICAS {
                return Err(bad("too many Google Drive object replicas"));
            }
            rows.push(
                self.row_by_id(&id)?
                    .ok_or_else(|| bad("recent Google Drive object disappeared"))?,
            );
        }
        let mut result = None;
        let mut seen_ids = BTreeSet::new();
        // Drive names are not unique. Concurrent honest writers may publish
        // identical bytes under separate generated IDs. Never update a file;
        // verify every distinct candidate before treating the name as usable.
        for row in rows {
            if !seen_ids.insert(row.id.clone()) {
                continue;
            }
            let bytes = self.media(&row, &name, &digest, cap)?;
            if result.as_ref().is_some_and(|previous| previous != &bytes) {
                return Err(bad("Google Drive immutable object collision"));
            }
            result = Some(bytes);
        }
        Ok(result)
    }

    fn allocate(&self) -> io::Result<String> {
        #[derive(Deserialize)]
        struct Ids {
            ids: Vec<String>,
            space: String,
        }
        let mut url = endpoint(&format!("{FILES}/generateIds"));
        url.query_pairs_mut()
            .append_pair("count", "1")
            .append_pair("space", SPACE);
        let response = self
            .http
            .request("GET", &url, &[], None, CONTROL_CAP, None)?;
        if response.status != 200 {
            return Err(response_error(response.status));
        }
        let mut ids: Ids = serde_json::from_slice(&response.body)?;
        if ids.space != SPACE || ids.ids.len() != 1 || !file_id(&ids.ids[0]) {
            return Err(bad("invalid generated Google Drive ID"));
        }
        Ok(ids.ids.pop().unwrap())
    }

    fn upload(&self, id: &str, name: &str, bytes: &[u8]) -> io::Result<Response> {
        let metadata = serde_json::to_vec(&serde_json::json!({
            "id": id, "name": name, "parents": [SPACE], "mimeType": BINARY,
        }))?;
        let mut url = endpoint(UPLOAD);
        if bytes.len() <= CHUNK {
            url.query_pairs_mut()
                .append_pair("uploadType", "multipart")
                .append_pair("fields", FIELDS);
            let boundary = Uuid::new_v4().simple().to_string();
            if bytes
                .windows(boundary.len())
                .any(|w| w == boundary.as_bytes())
            {
                return Err(bad("Google Drive multipart boundary collision"));
            }
            let mut body =
                format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n")
                    .into_bytes();
            body.extend(metadata);
            body.extend(format!("\r\n--{boundary}\r\nContent-Type: {BINARY}\r\n\r\n").as_bytes());
            body.extend(bytes);
            body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
            let content_type = format!("multipart/related; boundary={boundary}");
            return self.http.request(
                "POST",
                &url,
                &[("Content-Type", &content_type)],
                Some(&body),
                CONTROL_CAP,
                self.rate,
            );
        }

        // The documented multipart path is for <= 5 MB. Save data chunks fit
        // it, but a larger manifest uses bounded resumable chunks under a Drive
        // upload session. Never follow a redirect or permit a foreign origin.
        url.query_pairs_mut()
            .append_pair("uploadType", "resumable")
            .append_pair("fields", FIELDS);
        let length = bytes.len().to_string();
        let setup = self.http.request(
            "POST",
            &url,
            &[
                ("Content-Type", "application/json; charset=UTF-8"),
                ("X-Upload-Content-Type", BINARY),
                ("X-Upload-Content-Length", &length),
            ],
            Some(&metadata),
            CONTROL_CAP,
            None,
        )?;
        if setup.status != 200 {
            return Ok(setup);
        }
        let location = setup
            .location
            .as_deref()
            .and_then(|s| Url::parse(s).ok())
            .filter(|u| {
                u.origin() == url.origin()
                    && u.path() == UPLOAD
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
                    && u.as_str().len() <= 4096
                    && {
                        let mut ids = u.query_pairs().filter(|(k, _)| k == "upload_id");
                        ids.next().is_some_and(|(_, value)| {
                            !value.is_empty() && !value.chars().any(char::is_control)
                        }) && ids.next().is_none()
                    }
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unexpected Google Drive upload session location",
                )
            })?;
        let total = bytes.len();
        let mut offset = 0usize;
        let mut retries = 0u8;
        // Permit partial receipts but bound requests independently of byte progress.
        for _ in 0..total.div_ceil(CHUNK) + 8 {
            let end = offset.saturating_add(CHUNK).min(total);
            let range = format!("bytes {offset}-{}/{total}", end - 1);
            let sent = self.http.request(
                "PUT",
                &location,
                &[("Content-Type", BINARY), ("Content-Range", &range)],
                Some(&bytes[offset..end]),
                CONTROL_CAP,
                self.rate,
            );
            let mut queried_offset = false;
            let response = match sent {
                Ok(r) if !matches!(r.status, 429 | 500..=599) => r,
                _ if retries < 2 => {
                    retries += 1;
                    queried_offset = true;
                    // Ask what Drive actually accepted; never guess at the cursor
                    // after an ambiguous response, even for the final chunk.
                    self.http.request(
                        "PUT",
                        &location,
                        &[("Content-Range", &format!("bytes */{total}"))],
                        Some(&[]),
                        CONTROL_CAP,
                        self.rate,
                    )?
                }
                Ok(r) => return Ok(r),
                Err(e) => return Err(e),
            };
            if response.status != 308 {
                if matches!(response.status, 200 | 201) && end != total {
                    return Err(bad("Google Drive upload reported premature completion"));
                }
                return Ok(response);
            }
            let confirmed = match response.upload_range.as_deref() {
                Some(r) => r
                    .strip_prefix("bytes=0-")
                    .and_then(|v| v.parse::<usize>().ok())
                    .and_then(|n| n.checked_add(1))
                    .ok_or_else(|| bad("invalid Google Drive upload offset"))?,
                None => 0,
            };
            if confirmed < offset || confirmed > end || confirmed == total {
                return Err(bad("Google Drive reported an inconsistent upload offset"));
            }
            if confirmed > offset {
                retries = 0;
            } else if !queried_offset {
                retries += 1;
                if retries > 2 {
                    return Err(bad("Google Drive upload stopped progressing"));
                }
            }
            offset = confirmed;
        }
        Err(bad("Google Drive upload not finalized"))
    }

    pub(super) fn put(&self, bucket: &str, key: &str, bytes: &[u8]) -> io::Result<()> {
        let (name, digest) = remote_name(bucket, key)?;
        if bytes.len() > META || sha(bytes) != digest {
            return Err(bad("invalid Google Drive object for publication"));
        }
        let id = self.allocate()?;
        for attempt in 0..2 {
            let sent = self.upload(&id, &name, bytes);
            match &sent {
                Ok(response) if matches!(response.status, 200 | 201 | 409 | 500..=599) => {}
                Ok(response) => return Err(response_error(response.status)),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return sent.map(|_| ());
                }
                Err(_) => {}
            }

            // A lost response or a same-ID 409 may mean that this exact
            // create already committed. Verify the object before succeeding;
            // if retrying a positively absent object, reuse only this ID.
            if let Some(row) = self.row_by_id(&id)? {
                // Verify this exact ID even when search indexing lags. Check
                // every other replica too, without downloading this ID twice.
                let rows = self.list(
                    &format!("trashed = false and name = '{name}'"),
                    MAX_REPLICAS,
                )?;
                let mut seen = BTreeSet::new();
                for candidate in std::iter::once(row).chain(rows) {
                    if !seen.insert(candidate.id.clone()) {
                        continue;
                    }
                    if seen.len() > MAX_REPLICAS
                        || self.media(&candidate, &name, &digest, bytes.len())? != bytes
                    {
                        return Err(bad("Google Drive object readback mismatch"));
                    }
                }
                *self
                    .recent
                    .lock()
                    .map_err(|_| bad("Google Drive session state unavailable"))? = Some((name, id));
                return Ok(());
            }
            if attempt == 1 || sent.is_ok_and(|response| response.status == 409) {
                break;
            }
        }
        Err(bad("could not confirm Google Drive publication"))
    }

    pub(super) fn versions(&self) -> io::Result<Vec<Version>> {
        let prefix = format!("{NS}--history--");
        let rows = self.list(
            &format!("trashed = false and name contains '{prefix}'"),
            MAX_ITEMS,
        )?;
        let mut out = Vec::new();
        for row in rows {
            let Some(version) = row.name.strip_prefix(&prefix).and_then(Version::parse) else {
                continue;
            };
            if verify_row(&row, &row.name)? > META {
                return Err(bad("oversized Google Drive receipt"));
            }
            out.push(version);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{collections::VecDeque, sync::Arc};

    struct Step {
        method: &'static str,
        path: &'static str,
        content_type: Option<&'static str>,
        query: Option<(&'static str, &'static str)>,
        response: io::Result<Response>,
    }
    impl Step {
        fn reply(method: &'static str, path: &'static str, status: u16, body: Vec<u8>) -> Self {
            Self {
                method,
                path,
                content_type: None,
                query: None,
                response: Ok(Response {
                    status,
                    body,
                    location: None,
                    upload_range: None,
                    retry_after: None,
                }),
            }
        }
        fn json(method: &'static str, path: &'static str, value: Value) -> Self {
            Self::reply(method, path, 200, serde_json::to_vec(&value).unwrap())
        }
        fn expecting(mut self, q: &'static str, v: &'static str) -> Self {
            self.query = Some((q, v));
            self
        }
        fn ack(method: &'static str, pos: usize) -> Self {
            let mut step = Self::reply(method, UPLOAD, 308, vec![]);
            step.response.as_mut().unwrap().upload_range = Some(format!("bytes=0-{}", pos - 1));
            step
        }
        fn with_content(mut self, value: &'static str) -> Self {
            self.content_type = Some(value);
            self
        }
        fn location(mut self, loc: &str) -> Self {
            self.response.as_mut().unwrap().location = Some(loc.to_owned());
            self
        }
    }

    #[derive(Clone)]
    struct Fixture(Arc<Mutex<VecDeque<Step>>>);
    impl Http for Fixture {
        fn request(
            &self,
            method: &str,
            url: &Url,
            headers: &[(&str, &str)],
            body: Option<&[u8]>,
            cap: usize,
            _: Option<u64>,
        ) -> io::Result<Response> {
            let step = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected Drive request");
            assert_eq!(url.origin(), endpoint("/").origin());
            assert_eq!(method, step.method);
            assert_eq!(url.path(), step.path);
            if let Some((k, v)) = step.query {
                assert!(url.query_pairs().any(|pair| pair.0 == k && pair.1 == v));
            }
            if method == "POST" || method == "PUT" {
                assert!(body.is_some());
            }
            if let Some(content_type) = step.content_type {
                let sent = headers
                    .iter()
                    .find(|(k, _)| *k == "Content-Type")
                    .unwrap()
                    .1;
                assert!(sent.starts_with(content_type));
                if content_type != BINARY {
                    let text = String::from_utf8_lossy(body.unwrap());
                    assert!(text.contains("\"id\":\"first\""));
                    assert!(text.contains("\"parents\":[\"appDataFolder\"]"));
                }
            }
            let response = step.response?;
            if response.body.len() > cap {
                return Err(bad("fixture body exceeds transfer cap"));
            }
            Ok(response)
        }
    }
    fn script(steps: impl IntoIterator<Item = Step>) -> (GoogleDrive, Fixture) {
        let fixture = Fixture(Arc::new(Mutex::new(steps.into_iter().collect())));
        (
            GoogleDrive::with_http(fixture.clone(), None).unwrap(),
            fixture,
        )
    }
    fn row(id: &str, name: &str, size: usize) -> Value {
        json!({"id": id, "name": name, "size": size.to_string(), "spaces": [SPACE],
            "mimeType": BINARY, "trashed": false})
    }
    fn ids() -> Step {
        Step::json(
            "GET",
            "/drive/v3/files/generateIds",
            json!({"ids":["first"], "space":SPACE}),
        )
        .expecting("space", SPACE)
    }
    fn done(fixture: Fixture) {
        assert!(
            fixture.0.lock().unwrap().is_empty(),
            "missing expected Drive requests"
        );
    }

    #[test]
    fn exact_lookup_pages_replicas_and_rejects_a_wrong_digest() {
        let bytes = b"original";
        let key = sha(bytes);
        let (name, _) = remote_name("data", &key).unwrap();
        let (api, fixture) = script([
            Step::json(
                "GET",
                FILES,
                json!({"nextPageToken":"second-page", "files":[row("first",&name,bytes.len())]}),
            )
            .expecting("spaces", SPACE),
            Step::json(
                "GET",
                FILES,
                json!({"files":[row("second",&name,bytes.len())]}),
            )
            .expecting("pageToken", "second-page"),
            Step::reply("GET", "/drive/v3/files/first", 200, bytes.to_vec())
                .expecting("alt", "media"),
            Step::reply("GET", "/drive/v3/files/second", 200, b"modified".to_vec())
                .expecting("alt", "media"),
        ]);
        assert!(api.get("data", &key, bytes.len()).is_err());
        done(fixture);
    }

    #[test]
    fn immutable_create_retry_keeps_id_and_confirmed_read_survives_index_lag() {
        let bytes = b"fixture";
        let key = sha(bytes);
        let (name, _) = remote_name("data", &key).unwrap();
        let (api, fixture) = script([
            ids(),
            Step::reply("POST", UPLOAD, 503, vec![])
                .with_content("multipart/related;")
                .expecting("uploadType", "multipart"),
            Step::reply("GET", "/drive/v3/files/first", 404, vec![]),
            Step::reply("POST", UPLOAD, 409, vec![])
                .with_content("multipart/related;")
                .expecting("uploadType", "multipart"),
            Step::json(
                "GET",
                "/drive/v3/files/first",
                row("first", &name, bytes.len()),
            ),
            Step::json("GET", FILES, json!({"files":[]})),
            Step::reply("GET", "/drive/v3/files/first", 200, bytes.to_vec())
                .expecting("alt", "media"),
            Step::json("GET", FILES, json!({"files":[]})).expecting("spaces", SPACE),
            Step::json(
                "GET",
                "/drive/v3/files/first",
                row("first", &name, bytes.len()),
            ),
            Step::reply("GET", "/drive/v3/files/first", 200, bytes.to_vec())
                .expecting("alt", "media"),
        ]);
        api.init().unwrap();
        api.put("data", &key, bytes).unwrap();
        assert_eq!(
            api.get("data", &key, bytes.len()).unwrap().as_deref(),
            Some(&bytes[..])
        );
        done(fixture);
    }

    #[test]
    fn large_manifest_uses_pinned_upload_session_then_verifies_media() {
        let bytes = vec![42; CHUNK + 1];
        let key = sha(&bytes);
        let (name, _) = remote_name("data", &key).unwrap();
        let (api, fixture) = script([
            ids(),
            Step::reply("POST", UPLOAD, 200, vec![])
                .expecting("uploadType", "resumable")
                .with_content("application/json")
                .location("https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=fixture"),
            Step::reply("PUT", UPLOAD, 503, vec![]).with_content(BINARY),
            Step::ack("PUT", CHUNK).expecting("upload_id","fixture"),
            Step::reply("PUT", UPLOAD, 201, vec![])
                .expecting("upload_id", "fixture")
                .with_content(BINARY),
            Step::json("GET", "/drive/v3/files/first", row("first",&name,bytes.len())),
            Step::json("GET", FILES, json!({"files":[row("first",&name,bytes.len())]})),
            Step::reply("GET", "/drive/v3/files/first", 200, bytes.clone()).expecting("alt","media"),
        ]);
        api.put("data", &key, &bytes).unwrap();
        done(fixture);
    }

    #[test]
    fn incomplete_lists_and_foreign_upload_locations_never_publish() {
        let (api, fixture) = script([Step::json("GET", FILES, json!({"incompleteSearch": true}))]);
        let bytes = vec![42; CHUNK + 1];
        let key = sha(&bytes);
        assert!(api.get("data", &key, bytes.len()).is_err());
        assert!(api.get("wrong-bucket", &key, 1).is_err());
        done(fixture);

        let (api, fixture) = script([Step::reply("POST", UPLOAD, 200, vec![])
            .expecting("uploadType", "resumable")
            .with_content("application/json")
            .location("https://example.invalid/upload/drive/v3/files?upload_id=fixture")]);
        // Exercise just the setup; no second request may use the returned URL.
        assert!(api.upload("first", "fixture-name", &bytes).is_err());
        done(fixture);
    }

    #[test]
    fn list_history_accepts_only_canonical_receipts() {
        let version = Version {
            created_ms: 42,
            device: Uuid::new_v4().to_string(),
            digest: sha(b"fixture history"),
        };
        let (name, _) = remote_name("history", &version.name().unwrap()).unwrap();
        let (api, fixture) = script([Step::json(
            "GET",
            FILES,
            json!({"files":[
                row("first", &name, 15),
                row("second", &format!("{NS}--history--not-a-receipt"), 2),
                row("third", "unrelated.txt", 2),
            ]}),
        )
        .expecting("spaces", SPACE)]);
        assert_eq!(api.versions().unwrap(), vec![version]);
        done(fixture);
    }

    #[derive(Default)]
    struct DriveState {
        next: usize,
        files: std::collections::BTreeMap<String, (String, Vec<u8>)>,
        publication_order: Vec<String>,
        media_reads: usize,
    }
    #[derive(Clone, Default)]
    struct MemoryDrive(Arc<Mutex<DriveState>>);

    impl Http for MemoryDrive {
        fn request(
            &self,
            method: &str,
            url: &Url,
            headers: &[(&str, &str)],
            body: Option<&[u8]>,
            cap: usize,
            _: Option<u64>,
        ) -> io::Result<Response> {
            let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
            let mut s = self.0.lock().unwrap();
            let (status, data) = match (method, url.path()) {
                ("GET", "/drive/v3/files/generateIds") => {
                    assert_eq!(query["space"], SPACE);
                    s.next += 1;
                    (
                        200,
                        serde_json::to_vec(&json!({
                            "ids": [format!("fixture-{}", s.next)], "space": SPACE,
                        }))?,
                    )
                }
                ("GET", FILES) => {
                    assert_eq!(query["spaces"], SPACE);
                    let q = query["q"].as_ref();
                    let (exact, term) = if let Some((_, tail)) = q.split_once("name = '") {
                        (true, tail)
                    } else {
                        (false, q.split_once("name contains '").unwrap().1)
                    };
                    let term = term.strip_suffix("'").unwrap();
                    let found: Vec<_> = s
                        .files
                        .iter()
                        .filter_map(|(id, (n, b))| {
                            let matches = if exact {
                                n == term
                            } else {
                                n.starts_with(term)
                            };
                            matches.then(|| row(id, n, b.len()))
                        })
                        .collect();
                    (200, serde_json::to_vec(&json!({"files": found}))?)
                }
                ("GET", path) if path.starts_with("/drive/v3/files/") => {
                    let id = path.strip_prefix("/drive/v3/files/").unwrap();
                    if query.get("alt").is_some_and(|v| v == "media") {
                        s.media_reads += 1;
                    }
                    match s.files.get(id) {
                        Some((_, bytes)) if query.get("alt").is_some_and(|v| v == "media") => {
                            (200, bytes.clone())
                        }
                        Some((name, bytes)) => {
                            (200, serde_json::to_vec(&row(id, name, bytes.len()))?)
                        }
                        None => (404, Vec::new()),
                    }
                }
                ("POST", UPLOAD) => {
                    assert_eq!(query["uploadType"], "multipart");
                    let boundary = headers
                        .iter()
                        .find_map(|(k, v)| {
                            (*k == "Content-Type")
                                .then(|| v.strip_prefix("multipart/related; boundary=").unwrap())
                        })
                        .unwrap();
                    let body = body.unwrap();
                    let separator = format!("\r\n--{boundary}");
                    let find = |source: &[u8], needle: &[u8]| {
                        source
                            .windows(needle.len())
                            .position(|b| b == needle)
                            .unwrap()
                    };
                    let json_offset = find(body, b"\r\n\r\n") + 4;
                    let binary_part =
                        find(&body[json_offset..], separator.as_bytes()) + json_offset;
                    let metadata: Value = serde_json::from_slice(&body[json_offset..binary_part])?;
                    let data_offset = find(&body[binary_part..], b"\r\n\r\n") + binary_part + 4;
                    let end = find(&body[data_offset..], separator.as_bytes()) + data_offset;
                    assert_eq!(metadata["parents"], json!([SPACE]));
                    let id = metadata["id"].as_str().unwrap();
                    let name = metadata["name"].as_str().unwrap();
                    if s.files.contains_key(id) {
                        (409, Vec::new())
                    } else {
                        s.files
                            .insert(id.into(), (name.into(), body[data_offset..end].to_vec()));
                        s.publication_order.push(name.into());
                        (200, Vec::new())
                    }
                }
                _ => panic!("unexpected fixture operation"),
            };
            if data.len() > cap {
                return Err(bad("fixture body exceeds transfer cap"));
            }
            Ok(Response {
                status,
                body: data,
                location: None,
                upload_range: None,
                retry_after: None,
            })
        }
    }

    #[test]
    fn remote_publish_lists_and_retrieves_a_snapshot_through_google_appdata() {
        use super::super::{Remote, Transport};
        use crate::{Entry, GameIdentity, Location, Repository, Snapshot, Trigger};

        let temp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let sender = Repository::open(temp.path().join("source")).unwrap();
        let receiver = Repository::open(temp.path().join("target")).unwrap();
        let id = || Uuid::new_v4().to_string();
        let body = b"synthetic save data";
        let object = sha(body);
        let location = Location {
            id: id(),
            root: "custom".into(),
            relative: String::new(),
            label: "Fixture".into(),
        };
        let mut snapshot = Snapshot {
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
        {
            let guard = sender.lock().unwrap();
            guard
                .put_object(&body[..], &object, body.len() as u64)
                .unwrap();
            for (path, bytes) in [("slot2.sav", b"second"), ("slot3.sav", b"third!")] {
                let key = sha(bytes);
                guard.put_object(&bytes[..], &key, bytes.len() as u64).unwrap();
                snapshot.entries.push(Entry {
                    location_id: snapshot.locations[0].id.clone(),
                    path: path.into(),
                    object: Some(key),
                    size: bytes.len() as u64,
                });
            }
            guard.publish_snapshot(&snapshot).unwrap();
        }
        let drive = MemoryDrive::default();
        let remote = Remote {
            inner: Transport::Google(GoogleDrive::with_http(drive.clone(), None).unwrap()),
        };
        let device = id();
        let mut progress = Vec::new();
        let receipt = remote
            .publish_with_progress(&sender, &device, std::slice::from_ref(&snapshot.id),
                &Default::default(), |p| progress.push(p.bytes_done))
            .unwrap();
        assert!(progress.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(progress.last().copied(), Some(body.len() as u64 + 12));
        let first_order = drive.0.lock().unwrap().publication_order.clone();
        assert_eq!(first_order.len(), 5);
        assert_eq!(drive.0.lock().unwrap().media_reads, 5);
        assert!(
            first_order[..4]
                .iter()
                .all(|n| n.starts_with(&format!("{NS}--data--")))
        );
        assert!(first_order[4].starts_with(&format!("{NS}--history--")));
        assert_eq!(
            remote
                .publish(&sender, &device, std::slice::from_ref(&snapshot.id))
                .unwrap(),
            receipt
        );
        assert_eq!(drive.0.lock().unwrap().publication_order, first_order);

        // A different client sees only provider state, not the publisher's recent-ID hint.
        let second = Remote {
            inner: Transport::Google(GoogleDrive::with_http(drive, None).unwrap()),
        };
        assert_eq!(second.versions().unwrap(), vec![receipt.clone()]);
        assert_eq!(
            second.inspect(&receipt).unwrap()[0].snapshot_id,
            snapshot.id
        );
        assert_eq!(
            second.retrieve(&receiver, &receipt).unwrap(),
            vec![snapshot.id.clone()]
        );
        assert_eq!(receiver.read_snapshot(&snapshot.id).unwrap(), snapshot);
        receiver.verify_object(&object, body.len() as u64).unwrap();
    }
}
