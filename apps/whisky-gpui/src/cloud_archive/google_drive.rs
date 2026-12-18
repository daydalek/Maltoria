//! Google desktop Picker for game archives. This does not use the appDataFolder
//! backup client or its credentials. Drive grants drive.file; we only read.
use super::{ArchiveSource, Provider, RemoteObject};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    ops::Range,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const DRIVE: &str = "https://www.googleapis.com";
const METADATA_LIMIT: usize = 64 * 1024;
const RANGE_LIMIT: u64 = 4 * 1024 * 1024;
const CALLBACK_LIMIT: usize = 32 * 1024;
const MAX_PICKED: usize = 64;
const HEADER_LIMIT: usize = 32 * 1024;

fn bad(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}
fn denied(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, text)
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn file_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn token_text(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 8192
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-~+/=".contains(&b))
}
fn sha256_text(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn exactly_archive_scope(s: &str) -> bool {
    s.split_ascii_whitespace().eq([SCOPE])
}

#[derive(Clone)]
pub(crate) struct GoogleArchivePicker {
    id: String,
    desktop_secret: String,
}

impl GoogleArchivePicker {
    pub(crate) fn configured() -> io::Result<Self> {
        let id = std::env::var("MALTORIA_GOOGLE_ARCHIVE_CLIENT_ID")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| option_env!("MALTORIA_GOOGLE_ARCHIVE_CLIENT_ID").map(str::to_owned))
            .filter(|s| identifier(s))
            .ok_or_else(|| bad("Google archive Picker registration unavailable"))?;
        let desktop_secret = std::env::var("MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| option_env!("MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET").map(str::to_owned))
            .filter(|s| identifier(s))
            .ok_or_else(|| bad("Google archive Picker registration incomplete"))?;
        // Only compare public client IDs; never read a save client secret or any saved account data.
        let backup_client = std::env::var("MALTORIA_GOOGLE_DRIVE_CLIENT_ID")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| option_env!("MALTORIA_GOOGLE_DRIVE_CLIENT_ID").map(str::to_owned));
        if backup_client.as_deref() == Some(&id) {
            return Err(bad(
                "Google archive Picker needs a separate client registration",
            ));
        }
        Ok(Self { id, desktop_secret })
    }

    pub(crate) fn start(self) -> io::Result<GoogleArchiveConsent> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let callback = Url::parse(&format!(
            "http://127.0.0.1:{}/",
            listener.local_addr()?.port()
        ))
        .map_err(|_| bad("could not create Google Picker callback"))?;
        let state = ephemeral();
        let verifier = ephemeral();
        let mut url = Url::parse(AUTHORIZE).unwrap();
        url.query_pairs_mut()
            .append_pair("client_id", &self.id)
            .append_pair("redirect_uri", callback.as_str())
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("prompt", "consent")
            .append_pair("trigger_onepick", "true")
            .append_pair("allow_multiple", "true")
            .append_pair("include_granted_scopes", "false")
            .append_pair("access_type", "offline")
            .append_pair("state", &state)
            .append_pair(
                "code_challenge",
                &base64_url(&Sha256::digest(verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256");
        Ok(GoogleArchiveConsent {
            listener,
            callback,
            state,
            verifier,
            url,
            registration: self,
        })
    }
}

pub(crate) struct GoogleArchiveConsent {
    listener: TcpListener,
    callback: Url,
    state: String,
    verifier: String,
    url: Url,
    registration: GoogleArchivePicker,
}

struct Pick {
    code: String,
    ids: Vec<String>,
}

impl GoogleArchiveConsent {
    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    pub(crate) fn finish(
        self,
        cancel: &AtomicBool,
    ) -> io::Result<(GoogleArchiveSource, Vec<RemoteObject>)> {
        self.finish_with(cancel, Arc::new(Curl))
    }

    fn finish_with(
        self,
        cancel: &AtomicBool,
        http: Arc<dyn Http>,
    ) -> io::Result<(GoogleArchiveSource, Vec<RemoteObject>)> {
        let until = Instant::now() + Duration::from_secs(180);
        let stopped = || cancel.load(Ordering::Relaxed);
        while !stopped() && Instant::now() < until {
            let mut stream = match self.listener.accept() {
                Ok((stream, peer)) if peer.ip().is_loopback() => stream,
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            if stream.set_nonblocking(false).is_err() {
                continue;
            }
            let selection = match read_callback(&mut stream, &self.callback, &self.state) {
                Ok(Some(selection)) if !stopped() => selection,
                Ok(_) => {
                    reply(&mut stream, false);
                    continue;
                }
                Err(e) => {
                    reply(&mut stream, false);
                    return Err(e);
                }
            };
            reply(&mut stream, true);
            drop(stream);
            if stopped() {
                break;
            }
            let mut token = exchange(
                http.as_ref(),
                &self.registration,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", &selection.code),
                    ("code_verifier", &self.verifier),
                    ("redirect_uri", self.callback.as_str()),
                ],
            )?;
            if stopped() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Google Picker cancelled",
                ));
            }
            let account = account_id(http.as_ref(), &token.access)?;
            token.bound = true;
            let source = GoogleArchiveSource {
                registration: self.registration,
                token: Mutex::new(token),
                account,
                chosen: selection.ids.iter().cloned().collect(),
                http,
            };
            let mut objects = Vec::new();
            for id in selection.ids {
                if stopped() {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Google Picker cancelled",
                    ));
                }
                objects.push(source.metadata(&id)?);
            }
            return Ok((source, objects));
        }
        Err(io::Error::new(
            if stopped() {
                io::ErrorKind::Interrupted
            } else {
                io::ErrorKind::TimedOut
            },
            "Google Picker did not finish",
        ))
    }
}

fn reply(stream: &mut TcpStream, accepted: bool) {
    let line = if accepted {
        "204 No Content"
    } else {
        "400 Bad Request"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {line}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n"
    );
}

fn read_callback(stream: &mut TcpStream, callback: &Url, state: &str) -> io::Result<Option<Pick>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    if stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .is_err()
    {
        return Ok(None);
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    let end = loop {
        if let Some(n) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break n;
        }
        let Some(time) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        if time.is_zero()
            || data.len() >= CALLBACK_LIMIT
            || stream.set_read_timeout(Some(time)).is_err()
        {
            return Ok(None);
        }
        let room = buf.len().min(CALLBACK_LIMIT - data.len());
        match stream.read(&mut buf[..room]) {
            Ok(0) => return Ok(None),
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Ok(None),
        }
    };
    let Some(request) = std::str::from_utf8(&data[..end])
        .ok()
        .and_then(|s| s.split("\r\n").next())
    else {
        return Ok(None);
    };
    let mut fields = request.split_ascii_whitespace();
    let (Some("GET"), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Ok(None);
    };
    parse_callback(target, callback, state)
}

fn parse_callback(target: &str, callback: &Url, state: &str) -> io::Result<Option<Pick>> {
    if !target.starts_with("/?") || target.chars().any(char::is_control) {
        return Ok(None);
    }
    let Some(url) = callback
        .join(target)
        .ok()
        .filter(|u| u.origin() == callback.origin() && u.fragment().is_none())
    else {
        return Ok(None);
    };
    let single = |key: &str| -> Option<String> {
        let mut values = url.query_pairs().filter(|(k, _)| k == key);
        let value = values.next()?.1.into_owned();
        values.next().is_none().then_some(value)
    };
    let matching_state = single("state").is_some_and(|value| {
        value.len() == state.len()
            && value
                .bytes()
                .zip(state.bytes())
                .fold(0, |x, (a, b)| x | (a ^ b))
                == 0
    });
    if !matching_state {
        return Ok(None); // wrong or unrelated loopback traffic is not our callback
    }
    if url.query_pairs().any(|(k, _)| k == "error") {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Google Picker access was not granted",
        ));
    }
    if !single("scope").is_some_and(|scope| exactly_archive_scope(&scope)) {
        return Err(denied("Google Picker returned an unexpected scope"));
    }
    let code = single("code")
        .filter(|value| token_text(value))
        .ok_or_else(|| bad("Google Picker returned no valid authorization code"))?;
    let picks = single("picked_file_ids")
        .ok_or_else(|| bad("Google Picker returned no file selections"))?;
    let mut ids = Vec::new();
    let mut unique = BTreeSet::new();
    for item in picks.split(',') {
        if !file_id(item) || ids.len() >= MAX_PICKED || !unique.insert(item) {
            return Err(bad("Google Picker returned invalid file selections"));
        }
        ids.push(item.to_owned());
    }
    Ok(Some(Pick { code, ids }))
}

fn ephemeral() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn base64_url(data: &[u8]) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for parts in data.chunks(3) {
        let a = parts[0];
        let b = parts.get(1).copied().unwrap_or(0);
        let c = parts.get(2).copied().unwrap_or(0);
        out.push(alphabet[usize::from(a >> 2)] as char);
        out.push(alphabet[usize::from(((a & 3) << 4) | (b >> 4))] as char);
        if parts.len() > 1 {
            out.push(alphabet[usize::from(((b & 15) << 2) | (c >> 6))] as char);
        }
        if parts.len() > 2 {
            out.push(alphabet[usize::from(c & 63)] as char);
        }
    }
    out
}

struct Token {
    bound: bool,
    access: String,
    refresh: Option<String>,
    expires: Instant,
}

fn exchange(
    http: &dyn Http,
    reg: &GoogleArchivePicker,
    args: &[(&str, &str)],
) -> io::Result<Token> {
    #[derive(Deserialize)]
    struct Reply {
        access_token: String,
        token_type: String,
        expires_in: u64,
        refresh_token: Option<String>,
        scope: Option<String>,
    }
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("client_id", &reg.id)
        .append_pair("client_secret", &reg.desktop_secret);
    for (k, v) in args {
        form.append_pair(k, v);
    }
    let response = http.request(
        "POST",
        &Url::parse(TOKEN).unwrap(),
        None,
        None,
        Some(&form.finish()),
        METADATA_LIMIT,
    )?;
    if response.status != 200 {
        return Err(denied("Google Picker token request rejected"));
    }
    let reply: Reply = serde_json::from_slice(&response.body)
        .map_err(|_| bad("invalid Google Picker authorization response"))?;
    // OAuth token responses may omit scope when unchanged. The initial code
    // was bound to this exact scope by the Picker callback above; refreshes
    // also send this exact scope. Reject any explicit broader grant.
    if reply
        .scope
        .as_ref()
        .is_some_and(|s| !exactly_archive_scope(s))
        || !reply.token_type.eq_ignore_ascii_case("bearer")
        || !token_text(&reply.access_token)
        || reply.refresh_token.as_ref().is_some_and(|v| !token_text(v))
        || reply.expires_in == 0
    {
        return Err(denied(
            "Google Picker returned an invalid archive-only grant",
        ));
    }
    Ok(Token {
        bound: false,
        access: reply.access_token,
        refresh: reply.refresh_token,
        expires: Instant::now() + Duration::from_secs(reply.expires_in.min(3600).saturating_sub(5)),
    })
}

fn drive_url(path: &str) -> Url {
    Url::parse(DRIVE).unwrap().join(path).unwrap()
}
fn account_id(http: &dyn Http, token: &str) -> io::Result<String> {
    let mut url = drive_url("/drive/v3/about");
    url.query_pairs_mut()
        .append_pair("fields", "user(permissionId)");
    let response = http.request("GET", &url, Some(token), None, None, METADATA_LIMIT)?;
    if response.status != 200 {
        return Err(http_error(response.status));
    }
    let value: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|_| bad("invalid Google archive account response"))?;
    value
        .pointer("/user/permissionId")
        .and_then(|v| v.as_str())
        .filter(|s| identifier(s))
        .map(str::to_owned)
        .ok_or_else(|| bad("Google archive account identity unavailable"))
}

pub(crate) struct GoogleArchiveSource {
    registration: GoogleArchivePicker,
    token: Mutex<Token>,
    account: String,
    chosen: BTreeSet<String>,
    http: Arc<dyn Http>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    id: String,
    name: String,
    mime_type: String,
    drive_id: Option<String>,
    head_revision_id: Option<String>,
    size: Option<String>,
    sha256_checksum: Option<String>,
    trashed: bool,
    capabilities: Capabilities,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    can_download: bool,
}

impl GoogleArchiveSource {
    fn access(&self, rejected: Option<&str>) -> io::Result<String> {
        let mut token = self
            .token
            .lock()
            .map_err(|_| bad("Google archive token state unavailable"))?;
        if Instant::now() >= token.expires || rejected == Some(token.access.as_str()) {
            let refresh = token
                .refresh
                .as_deref()
                .ok_or_else(|| denied("Google Picker authorization expired; select files again"))?;
            let mut next = exchange(
                self.http.as_ref(),
                &self.registration,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh),
                    ("scope", SCOPE),
                ],
            )?;
            if next.refresh.is_none() {
                next.refresh = token.refresh.take();
            }
            *token = next;
        }
        if !token.bound {
            if account_id(self.http.as_ref(), &token.access)? != self.account {
                token.refresh = None;
                token.access.clear();
                token.expires = Instant::now();
                return Err(denied("Google Picker account changed"));
            }
            token.bound = true;
        }
        Ok(token.access.clone())
    }

    fn get(&self, url: &Url, range: Option<&str>, cap: usize) -> io::Result<HttpReply> {
        let access = self.access(None)?;
        let response = self
            .http
            .request("GET", url, Some(&access), range, None, cap)?;
        if response.status != 401 {
            return Ok(response);
        }
        self.http.request(
            "GET",
            url,
            Some(&self.access(Some(&access))?),
            range,
            None,
            cap,
        )
    }

    fn item_url(&self, item: &str) -> io::Result<Url> {
        if !file_id(item) || !self.chosen.contains(item) {
            return Err(denied(
                "Google archive file was not selected in this Picker session",
            ));
        }
        let mut url = drive_url("/drive/v3/files/");
        url.path_segments_mut()
            .map_err(|_| bad("invalid Google Drive archive endpoint"))?
            .pop_if_empty()
            .push(item);
        url.query_pairs_mut()
            .append_pair("supportsAllDrives", "true");
        Ok(url)
    }

    fn metadata(&self, item: &str) -> io::Result<RemoteObject> {
        let mut url = self.item_url(item)?;
        url.query_pairs_mut().append_pair("fields",
            "id,name,mimeType,driveId,headRevisionId,size,sha256Checksum,trashed,capabilities(canDownload)");
        let response = self.get(&url, None, METADATA_LIMIT)?;
        if response.status != 200 {
            return Err(http_error(response.status));
        }
        let data: Metadata = serde_json::from_slice(&response.body)
            .map_err(|_| bad("invalid Google archive metadata"))?;
        if data.id != item
            || data.trashed
            || !data.capabilities.can_download
            || data.mime_type.is_empty()
            || data.mime_type.starts_with("application/vnd.google-apps.")
            || data.name.is_empty()
            || data.name.len() > 1024
            || data.name.chars().any(char::is_control)
        {
            return Err(bad(
                "selected Google item is not downloadable binary content",
            ));
        }
        let drive = match data.drive_id {
            Some(id) if identifier(&id) => format!("shared:{id}"),
            None => "personal".to_owned(),
            _ => return Err(bad("invalid shared Google Drive identity")),
        };
        let revision = data
            .head_revision_id
            .filter(|v| identifier(v))
            .ok_or_else(|| bad("selected Google file has no stable head revision"))?;
        let sha256 = data
            .sha256_checksum
            .filter(|v| sha256_text(v))
            .ok_or_else(|| bad("selected Google file does not expose a SHA-256 content digest"))?;
        let length = data
            .size
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .ok_or_else(|| bad("invalid Google archive length"))?;
        Ok(RemoteObject {
            provider: Provider::GoogleDrive,
            account: self.account.clone(),
            drive,
            item: data.id,
            revision,
            name: data.name,
            length,
            sha256: Some(sha256),
        })
    }
}

impl ArchiveSource for GoogleArchiveSource {
    fn refresh(&self, object: &RemoteObject) -> io::Result<RemoteObject> {
        if object.provider != Provider::GoogleDrive || object.account != self.account {
            return Err(denied("Google archive belongs to a different account"));
        }
        self.metadata(&object.item)
    }

    fn read_range(&self, object: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
        if range.start >= range.end
            || range.end > object.length
            || range.end - range.start > RANGE_LIMIT
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Google archive range",
            ));
        }
        let current = self.refresh(object)?;
        if (
            current.drive,
            current.item,
            current.revision,
            current.length,
            current.sha256,
        ) != (
            object.drive.clone(),
            object.item.clone(),
            object.revision.clone(),
            object.length,
            object.sha256.clone(),
        ) {
            return Err(bad("Google archive changed since selection"));
        }
        let mut url = self.item_url(&object.item)?;
        url.query_pairs_mut().append_pair("alt", "media");
        let requested = format!("bytes={}-{}", range.start, range.end - 1);
        let cap = (range.end - range.start) as usize;
        let response = self.get(&url, Some(&requested), cap)?;
        if !matches!(response.status, 200 | 206) {
            return Err(http_error(response.status));
        }
        let exact = format!("bytes {}-{}/{}", range.start, range.end - 1, object.length);
        let extent_ok = match response.status {
            206 => response.content_range.as_deref() == Some(exact.as_str()),
            200 => {
                range.start == 0 && range.end == object.length && response.content_range.is_none()
            }
            _ => false,
        };
        if !extent_ok || response.body.len() != cap {
            return Err(bad(
                "Google archive response does not match the requested range",
            ));
        }
        // files.get downloads the current blob. A write could race the metadata
        // check above; the manifest's full SHA-256 MUST be verified over the
        // assembled file before any extraction or installation.
        Ok(response.body)
    }
}

fn http_error(status: u16) -> io::Error {
    match status {
        401 | 403 => denied("Google Drive archive access denied"),
        404 => io::Error::new(
            io::ErrorKind::NotFound,
            "selected Google Drive archive not found",
        ),
        429 => io::Error::new(
            io::ErrorKind::WouldBlock,
            "Google Drive archive requests rate limited",
        ),
        _ => bad("Google Drive archive request failed"),
    }
}

struct HttpReply {
    status: u16,
    content_range: Option<String>,
    body: Vec<u8>,
}
trait Http: Send + Sync {
    fn request(
        &self,
        method: &str,
        url: &Url,
        token: Option<&str>,
        range: Option<&str>,
        form: Option<&str>,
        cap: usize,
    ) -> io::Result<HttpReply>;
}
struct Curl;
impl Http for Curl {
    fn request(
        &self,
        method: &str,
        url: &Url,
        token: Option<&str>,
        range: Option<&str>,
        form: Option<&str>,
        cap: usize,
    ) -> io::Result<HttpReply> {
        let permitted = url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && match method {
                "POST" => {
                    url.as_str() == TOKEN && token.is_none() && range.is_none() && form.is_some()
                }
                "GET" => {
                    url.host_str() == Some("www.googleapis.com")
                        && url.path().starts_with("/drive/v3/")
                        && token.is_some()
                        && form.is_none()
                }
                _ => false,
            };
        if !permitted || cap > RANGE_LIMIT as usize || token.is_some_and(|s| !token_text(s)) {
            return Err(denied("unexpected Google archive transfer destination"));
        }
        let mut config = Vec::new();
        config_line(&mut config, "url", url.as_str())?;
        if let Some(token) = token {
            config_line(
                &mut config,
                "header",
                &format!("Authorization: Bearer {token}"),
            )?;
        }
        if let Some(range) = range {
            config_line(&mut config, "header", &format!("Range: {range}"))?;
        }
        if let Some(form) = form {
            config_line(
                &mut config,
                "header",
                "Content-Type: application/x-www-form-urlencoded",
            )?;
            config_line(&mut config, "data-raw", form)?;
        }
        config_line(&mut config, "header", "Accept-Encoding: identity")?;
        let mut child = Command::new("/usr/bin/curl")
            .env_remove("SSLKEYLOGFILE")
            .args([
                "--disable",
                "--silent",
                "--fail",
                "--include",
                "--suppress-connect-headers",
                "--globoff",
                "--proto",
                "=https",
                "--max-redirs",
                "0",
                "--connect-timeout",
                "12",
                "--max-time",
                "90",
                "--write-out",
                "\\n%{http_code}",
                "--request",
                method,
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let config_sent = child.stdin.take().unwrap().write_all(&config);
        let mut bytes = Vec::new();
        let max = cap + 2 * HEADER_LIMIT + 4;
        let read = if config_sent.is_ok() {
            child
                .stdout
                .take()
                .unwrap()
                .take((max + 1) as u64)
                .read_to_end(&mut bytes)
        } else {
            Err(bad("Google archive request could not be prepared"))
        };
        if read.is_err() || bytes.len() > max {
            let _ = child.kill();
        }
        let exit = child.wait()?;
        read?;
        if bytes.len() > max {
            return Err(bad("Google archive transfer exceeds the byte limit"));
        }
        parse_curl_output(&bytes, cap, exit.code())
    }
}

fn parse_curl_output(bytes: &[u8], cap: usize, exit: Option<i32>) -> io::Result<HttpReply> {
    let tail = bytes
        .len()
        .checked_sub(4)
        .ok_or_else(|| bad("Google archive status unavailable"))?;
    let status = std::str::from_utf8(&bytes[tail..])
        .ok()
        .and_then(|v| v.strip_prefix('\n'))
        .and_then(|n| n.parse::<u16>().ok())
        .filter(|n| (100..=599).contains(n))
        .ok_or_else(|| bad("Google archive status unavailable"))?;
    if exit == Some(22) && status >= 400 {
        return Ok(HttpReply {
            status,
            content_range: None,
            body: Vec::new(),
        });
    }
    if exit != Some(0) {
        return Err(bad("Google archive transport failed"));
    }
    let response = parse_http(&bytes[..tail], cap)?;
    if status != response.status {
        return Err(bad("Google archive status mismatch"));
    }
    Ok(response)
}

fn config_line(out: &mut Vec<u8>, key: &str, value: &str) -> io::Result<()> {
    if value.chars().any(char::is_control) {
        return Err(bad("invalid Google archive transfer parameter"));
    }
    writeln!(
        out,
        "{key} = \"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

fn parse_http(mut bytes: &[u8], cap: usize) -> io::Result<HttpReply> {
    // Curl exposes both headers and decoded body on its bounded stdout stream.
    // Unlike %header{...}, this is also supported by older Linux curl.
    for _ in 0..2 {
        let head_len = bytes[..bytes.len().min(HEADER_LIMIT)]
            .windows(4)
            .position(|s| s == b"\r\n\r\n")
            .ok_or_else(|| bad("Google archive HTTP headers missing or too large"))?;
        let head = std::str::from_utf8(&bytes[..head_len])
            .map_err(|_| bad("invalid Google archive HTTP headers"))?;
        bytes = &bytes[head_len + 4..];
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split_ascii_whitespace();
        if !first.next().is_some_and(|s| s.starts_with("HTTP/")) {
            return Err(bad("invalid Google archive HTTP status line"));
        }
        let status: u16 = first
            .next()
            .and_then(|s| s.parse().ok())
            .filter(|n| (100..=599).contains(n))
            .ok_or_else(|| bad("invalid Google archive HTTP status"))?;
        if status < 200 {
            continue;
        }
        let mut content_range = None;
        for line in lines {
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| bad("invalid Google archive HTTP header"))?;
            if name.eq_ignore_ascii_case("content-range")
                && content_range.replace(value.trim().to_owned()).is_some()
            {
                return Err(bad("duplicate Google archive Content-Range"));
            }
            if name.eq_ignore_ascii_case("content-encoding")
                && !value.trim().eq_ignore_ascii_case("identity")
            {
                return Err(bad("unexpected Google archive content encoding"));
            }
        }
        if bytes.len() > cap {
            return Err(bad("Google archive response exceeds its byte limit"));
        }
        return Ok(HttpReply {
            status,
            content_range,
            body: bytes.to_vec(),
        });
    }
    Err(bad("Google archive HTTP response did not finish"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BODY: &[u8] = b"binary archive fixture";

    fn registration() -> GoogleArchivePicker {
        GoogleArchivePicker {
            id: "synthetic-client".into(),
            desktop_secret: "synthetic-secret".into(),
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Normal,
        IgnoreRange,
        WrongTotal,
        ReplaceObject,
    }
    struct Fixture {
        mode: Mutex<Mode>,
    }
    impl Fixture {
        fn new() -> Self {
            Self {
                mode: Mutex::new(Mode::Normal),
            }
        }
    }

    impl Http for Fixture {
        fn request(
            &self,
            method: &str,
            url: &Url,
            token: Option<&str>,
            range: Option<&str>,
            form: Option<&str>,
            cap: usize,
        ) -> io::Result<HttpReply> {
            let mode = *self.mode.lock().unwrap();
            let mut status = 200;
            let mut content_range = None;
            let body = match (method, url.path()) {
                ("POST", "/token") => {
                    assert_eq!(url.as_str(), TOKEN);
                    assert_eq!(token, None);
                    let form: std::collections::BTreeMap<_, _> =
                        url::form_urlencoded::parse(form.unwrap().as_bytes()).collect();
                    assert_eq!(form["client_id"], "synthetic-client");
                    assert_eq!(form["grant_type"], "authorization_code");
                    assert_eq!(form["code_verifier"].len(), 64);
                    assert_eq!(form["code"], "synthetic/code");
                    assert!(form["redirect_uri"].starts_with("http://127.0.0.1:"));
                    serde_json::to_vec(&json!({
                        "access_token": "synthetic-access", "refresh_token": "synthetic-refresh",
                        "scope": SCOPE, "expires_in": 3600, "token_type": "Bearer",
                    }))?
                }
                ("GET", "/drive/v3/about") => {
                    assert_eq!(token, Some("synthetic-access"));
                    serde_json::to_vec(&json!({"user":{"permissionId":"test-account"}}))?
                }
                ("GET", p) if p.starts_with("/drive/v3/files/") => {
                    assert_eq!(token, Some("synthetic-access"));
                    let id = p.strip_prefix("/drive/v3/files/").unwrap();
                    assert!(matches!(id, "part-02" | "part-01"));
                    match range {
                        None => serde_json::to_vec(&json!({
                            "id":id, "name":format!("Game-{id}.zip"), "mimeType":"application/zip",
                            "headRevisionId":if mode == Mode::ReplaceObject { "rev-new" } else { "rev-pinned" },
                            "size":BODY.len().to_string(), "sha256Checksum":format!("{:x}", Sha256::digest(BODY)),
                            "trashed":false, "capabilities":{"canDownload":true},
                        }))?,
                        Some("bytes=0-5") => {
                            assert!(url.query_pairs().any(|(k, v)| k == "alt" && v == "media"));
                            status = if mode == Mode::IgnoreRange { 200 } else { 206 };
                            if status == 206 {
                                let total = BODY.len() + usize::from(mode == Mode::WrongTotal);
                                content_range = Some(format!("bytes 0-5/{total}"));
                            }
                            BODY[..6].to_vec()
                        }
                        Some(other) => panic!("unexpected fixture range {other}"),
                    }
                }
                _ => panic!("unexpected fixture request"),
            };
            assert!(body.len() <= cap);
            Ok(HttpReply {
                status,
                content_range,
                body,
            })
        }
    }

    fn complete_picker(http: Arc<Fixture>) -> (GoogleArchiveSource, Vec<RemoteObject>) {
        let pending = registration().start().unwrap();
        let pairs: std::collections::BTreeMap<_, _> = pending.url().query_pairs().collect();
        assert_eq!(pairs["scope"], SCOPE);
        assert_eq!(pairs["prompt"], "consent");
        assert_eq!(pairs["trigger_onepick"], "true");
        assert_eq!(pairs["allow_multiple"], "true");
        assert_eq!(pairs["include_granted_scopes"], "false");
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["code_challenge"].len(), 43);
        let mut callback = pending.callback.clone();
        callback
            .query_pairs_mut()
            .append_pair("state", &pairs["state"])
            .append_pair("scope", SCOPE)
            .append_pair("code", "synthetic/code")
            .append_pair("picked_file_ids", "part-02,part-01");
        assert!(callback.port().is_some());
        let port = callback.port().unwrap();
        let query = callback.query().unwrap().to_owned();
        let browser = std::thread::spawn(move || {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            write!(s, "GET /?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let mut answer = String::new();
            s.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 204 "));
        });
        let result = pending.finish_with(&AtomicBool::new(false), http).unwrap();
        browser.join().unwrap();
        result
    }

    #[test]
    fn actual_picker_ingress_keeps_multiple_selected_ids_and_checks_ranges() {
        let (source, selected) = complete_picker(Arc::new(Fixture::new()));
        assert_eq!(
            selected.iter().map(|o| o.item.as_str()).collect::<Vec<_>>(),
            ["part-02", "part-01"]
        );
        assert_eq!(selected[0].account, "test-account");
        assert_eq!(selected[0].revision, "rev-pinned");
        assert_eq!(
            selected[0].sha256.as_deref(),
            Some(format!("{:x}", Sha256::digest(BODY)).as_str())
        );
        assert_eq!(source.read_range(&selected[0], 0..6).unwrap(), &BODY[..6]);

        let mut outside = selected[0].clone();
        outside.item = "not-picked".into();
        assert_eq!(
            source.read_range(&outside, 0..6).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        outside.item = "part-02".into();
        outside.account = "other-account".into();
        assert_eq!(
            source.refresh(&outside).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn replacement_wrong_total_or_ignored_partial_gets_no_accepted_bytes() {
        let fake = Arc::new(Fixture::new());
        let (source, selected) = complete_picker(fake.clone());
        for mode in [Mode::IgnoreRange, Mode::WrongTotal, Mode::ReplaceObject] {
            *fake.mode.lock().unwrap() = mode;
            assert!(source.read_range(&selected[0], 0..6).is_err());
        }
    }

    #[test]
    fn invalid_callbacks_do_not_exchange_broader_scope_or_accept_extra_item_ids() {
        let callback = Url::parse("http://127.0.0.1:12345/").unwrap();
        let query = |state: &str, scope: &str, picks: &str| {
            let mut url = callback.clone();
            url.query_pairs_mut()
                .append_pair("state", state)
                .append_pair("code", "synthetic/code")
                .append_pair("scope", scope)
                .append_pair("picked_file_ids", picks);
            format!("/?{}", url.query().unwrap())
        };
        assert!(
            parse_callback(&query("other", SCOPE, "a"), &callback, "test-state")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_callback(
                &query("test-state", &format!("{SCOPE} openid"), "a"),
                &callback,
                "test-state"
            )
            .is_err()
        );
        assert!(
            parse_callback(&query("test-state", SCOPE, "a,a"), &callback, "test-state").is_err()
        );
        assert!(
            parse_callback(
                &query("test-state", SCOPE, "a,../bad"),
                &callback,
                "test-state"
            )
            .is_err()
        );
    }

    #[test]
    fn rotated_grant_is_quarantined_until_identity_lookup_succeeds() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Rotates {
            tokens: AtomicUsize,
            profiles: AtomicUsize,
        }
        impl Http for Rotates {
            fn request(
                &self,
                method: &str,
                url: &Url,
                token: Option<&str>,
                _: Option<&str>,
                form: Option<&str>,
                _: usize,
            ) -> io::Result<HttpReply> {
                let body = match (method, url.path()) {
                    ("POST", "/token") => {
                        assert_eq!(self.tokens.fetch_add(1, Ordering::Relaxed), 0);
                        assert!(form.unwrap().contains("refresh_token=before"));
                        json!({"token_type":"Bearer","scope": SCOPE,"access_token":"next","refresh_token":"after","expires_in":3600})
                    }
                    ("GET", "/drive/v3/about") => {
                        assert_eq!(token, Some("next"));
                        if self.profiles.fetch_add(1, Ordering::Relaxed) == 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "temporary fixture failure",
                            ));
                        }
                        json!({"user":{"permissionId":"account"}})
                    }
                    _ => panic!("unexpected request"),
                };
                Ok(HttpReply {
                    status: 200,
                    content_range: None,
                    body: serde_json::to_vec(&body)?,
                })
            }
        }
        let http = Arc::new(Rotates {
            tokens: 0.into(),
            profiles: 0.into(),
        });
        let source = GoogleArchiveSource {
            registration: registration(),
            account: "account".to_owned(),
            chosen: BTreeSet::new(),
            http: http.clone(),
            token: Mutex::new(Token {
                bound: true,
                refresh: Some("before".into()),
                access: "old".into(),
                expires: Instant::now(),
            }),
        };
        assert_eq!(
            source.access(None).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        {
            let t = source.token.lock().unwrap();
            assert!(!t.bound);
            assert_eq!(t.refresh.as_deref(), Some("after"));
        }
        assert_eq!(source.access(None).unwrap(), "next");
        assert!(source.token.lock().unwrap().bound);
        assert_eq!(http.tokens.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn curl_error_status_survives_absent_headers() {
        for code in [401, 403, 404, 429] {
            assert_eq!(
                parse_curl_output(format!("\n{code}").as_bytes(), 0, Some(22))
                    .unwrap()
                    .status,
                code
            );
        }
        assert!(parse_curl_output(b"\n000", 0, Some(7)).is_err());
    }

    #[test]
    fn http_header_parser_keeps_body_binary_and_refuses_ambiguous_ranges() {
        let good = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 206\r\nContent-Range: bytes 4-5/7\r\n\r\n\x00\xff";
        let reply = parse_http(good, 2).unwrap();
        assert_eq!(reply.status, 206);
        assert_eq!(reply.content_range.as_deref(), Some("bytes 4-5/7"));
        assert_eq!(reply.body, [0, 255]);
        assert!(parse_http(good, 1).is_err());
        assert!(
            parse_http(
                b"HTTP/2 206\r\ncontent-range: bytes 4-5/7\r\nContent-Range: bytes 0-1/8\r\n\r\nxx",
                2
            )
            .is_err()
        );
        assert!(parse_http(b"HTTP/2 206\r\nContent-Encoding: gzip\r\n\r\nxx", 2).is_err());
    }
}
