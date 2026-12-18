//! Desktop OAuth and deliberately small HTTPS transport for explicit cloud backups.
use super::{bad, bounded};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

mod onedrive_archive;
pub use onedrive_archive::{
    ArchiveAuthorization, ArchiveHttpResponse, ArchiveRegistration, ArchiveSession,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    GoogleDrive,
    OneDrive,
}

impl Provider {
    fn endpoints(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::GoogleDrive => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/auth/drive.appdata",
            ),
            Self::OneDrive => (
                "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
                "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
                "https://graph.microsoft.com/Files.ReadWrite.AppFolder offline_access",
            ),
        }
    }

    fn api_host(self) -> &'static str {
        match self {
            Self::GoogleDrive => "www.googleapis.com",
            Self::OneDrive => "graph.microsoft.com",
        }
    }
}

/// App registration data, not account credentials. Never derive Debug.
#[derive(Clone)]
pub struct Registration {
    provider: Provider,
    id: String,
    desktop_secret: Option<String>,
    onedrive_archive: bool,
}

impl Registration {
    /// Runtime overrides support development; release builds can supply the same
    /// variables at compile time. Google requires the installed-app client secret.
    pub fn configured(provider: Provider) -> io::Result<Self> {
        let (id, secret) = match provider {
            Provider::GoogleDrive => (
                std::env::var("MALTORIA_GOOGLE_DRIVE_CLIENT_ID")
                    .ok()
                    .or_else(|| option_env!("MALTORIA_GOOGLE_DRIVE_CLIENT_ID").map(str::to_owned)),
                std::env::var("MALTORIA_GOOGLE_DRIVE_DESKTOP_SECRET")
                    .ok()
                    .or_else(|| {
                        option_env!("MALTORIA_GOOGLE_DRIVE_DESKTOP_SECRET").map(str::to_owned)
                    }),
            ),
            Provider::OneDrive => (
                std::env::var("MALTORIA_ONEDRIVE_CLIENT_ID")
                    .ok()
                    .or_else(|| option_env!("MALTORIA_ONEDRIVE_CLIENT_ID").map(str::to_owned)),
                None,
            ),
        };
        let id = id
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 512
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .ok_or_else(|| bad("cloud OAuth app registration unavailable"))?;
        if provider == Provider::GoogleDrive
            && !secret.as_ref().is_some_and(|s| {
                !s.is_empty()
                    && s.len() <= 512
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
        {
            return Err(bad("Google desktop OAuth registration incomplete"));
        }
        Ok(Self {
            provider,
            id,
            desktop_secret: secret,
            onedrive_archive: false,
        })
    }

    pub fn start(
        self,
        received: &'static str,
        rejected: &'static str,
    ) -> io::Result<Authorization> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let callback = match self.provider {
            Provider::GoogleDrive => format!("http://127.0.0.1:{port}/"),
            // Entra explicitly ignores dynamic ports for a registered localhost
            // native redirect. The listener itself still binds only 127.0.0.1.
            Provider::OneDrive => format!("http://localhost:{port}/oauth/maltoria"),
        };
        let state = random_str();
        let verifier = random_str();
        let mut url =
            Url::parse(self.provider.endpoints().0).map_err(|_| bad("invalid authorize URL"))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.id)
            .append_pair("redirect_uri", &callback)
            .append_pair(
                "scope",
                if self.onedrive_archive {
                    "https://graph.microsoft.com/Files.Read offline_access"
                } else {
                    self.provider.endpoints().2
                },
            )
            .append_pair("state", &state)
            .append_pair(
                "code_challenge",
                &base64url(&Sha256::digest(verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "select_account");
        if self.provider == Provider::GoogleDrive {
            url.query_pairs_mut().append_pair("access_type", "offline");
        }
        Ok(Authorization {
            registration: self,
            listener,
            callback,
            state,
            verifier,
            url,
            received,
            rejected,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }
}

fn random_str() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn base64url(bytes: &[u8]) -> String {
    let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        out.push(table[(a >> 2) as usize] as char);
        out.push(table[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(table[(((b & 15) << 2) | (c >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(table[(c & 63) as usize] as char);
        }
    }
    out
}

pub struct Authorization {
    registration: Registration,
    listener: TcpListener,
    callback: String,
    state: String,
    verifier: String,
    url: Url,
    received: &'static str,
    rejected: &'static str,
    cancelled: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct CancelAuthorization(Arc<AtomicBool>);
impl CancelAuthorization {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
impl Authorization {
    pub fn url(&self) -> &str {
        self.url.as_str()
    }
    pub fn cancellation(&self) -> CancelAuthorization {
        CancelAuthorization(self.cancelled.clone())
    }
    /// Run on a background worker. Callback listener is loopback-only and temporary.
    pub fn complete(self) -> io::Result<Session> {
        self.complete_inner(None)
    }

    fn complete_inner(self, external: Option<&AtomicBool>) -> io::Result<Session> {
        let cancelled = || {
            self.cancelled.load(Ordering::Relaxed)
                || external.is_some_and(|flag| flag.load(Ordering::Relaxed))
        };
        let deadline = Instant::now() + Duration::from_secs(180);
        while !cancelled() && Instant::now() < deadline {
            match self.listener.accept() {
                Ok((mut stream, peer)) if peer.ip().is_loopback() => {
                    let Some(reply) = callback_code(&mut stream, &self.callback, &self.state)?
                    else {
                        browser_reply(&mut stream, "400 Bad Request", self.rejected);
                        continue;
                    };
                    let code = match reply {
                        Ok(code) => code,
                        Err(e) => {
                            browser_reply(&mut stream, "400 Bad Request", self.rejected);
                            return Err(e);
                        }
                    };
                    if cancelled() {
                        browser_reply(&mut stream, "400 Bad Request", self.rejected);
                        break;
                    }
                    // Finish the browser navigation before the network exchange.
                    // The desktop UI authoritatively reports whether sign-in worked.
                    browser_reply(&mut stream, "200 OK", self.received);
                    drop(stream);
                    let token = exchange(
                        &self.registration,
                        &[
                            ("grant_type", "authorization_code"),
                            ("code", &code),
                            ("redirect_uri", &self.callback),
                            ("code_verifier", &self.verifier),
                        ],
                    )?;
                    let binding = account_binding(&self.registration, &token.access)?;
                    if cancelled() {
                        break;
                    }
                    return Ok(Session {
                        binding,
                        registration: self.registration,
                        token: Arc::new(Mutex::new(token)),
                    });
                }
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "cloud sign-in timed out or was cancelled",
        ))
    }
}

fn callback_code(
    stream: &mut TcpStream,
    callback: &str,
    state: &str,
) -> io::Result<Option<io::Result<String>>> {
    // Bound the entire read, not only each socket receive.
    let mut request = Vec::new();
    let mut buf = [0u8; 1024];
    let deadline = Instant::now() + Duration::from_secs(2);
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        if remaining.is_zero() || request.len() >= 8192 {
            return Ok(None);
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return Ok(None),
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    if request.len() > 8192 {
        return Ok(None);
    }
    let Some(request) = std::str::from_utf8(&request).ok() else {
        return Ok(None);
    };
    Ok(parse_callback(request, callback, state))
}

fn parse_callback(request: &str, callback: &str, state: &str) -> Option<io::Result<String>> {
    let mut lines = request.split("\r\n");
    let path = lines
        .next()?
        .strip_prefix("GET ")?
        .strip_suffix(" HTTP/1.1")?;
    let (route, query) = path.split_once('?')?;
    let (host, expected_route) = callback.strip_prefix("http://")?.split_once('/')?;
    if route.strip_prefix('/')? != expected_route {
        return None;
    }
    let mut hosts = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != host || hosts.next().is_some() {
        return None;
    }
    let mut got_state = None;
    let mut code = None;
    let mut error = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match k.as_ref() {
            "state" => &mut got_state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(v.into_owned()).is_some() {
            return None;
        }
    }
    if got_state.as_deref() != Some(state) {
        return None;
    }
    if error.is_some() {
        return Some(Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cloud authorization declined",
        )));
    }
    Some(
        code.filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
            .ok_or_else(|| bad("invalid cloud authorization code")),
    )
}

fn browser_reply(stream: &mut TcpStream, status: &str, text: &str) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    );
}

struct Token {
    access: String,
    refresh: Option<String>,
    expires: Instant,
}

#[derive(Deserialize)]
struct WireToken {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    token_type: String,
}

fn exchange(reg: &Registration, fields: &[(&str, &str)]) -> io::Result<Token> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields.iter().copied());
    form.append_pair("client_id", &reg.id);
    if let Some(secret) = &reg.desktop_secret {
        form.append_pair("client_secret", secret);
    }
    let body = form.finish();
    let endpoint = Url::parse(reg.provider.endpoints().1).map_err(|_| bad("invalid token URL"))?;
    let response = call(
        "POST",
        &endpoint,
        &[("Content-Type", "application/x-www-form-urlencoded")],
        None,
        Body::Form(&body),
        64 * 1024,
        None,
    )?;
    if response.status != 200 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cloud authorization rejected",
        ));
    }
    let v: WireToken =
        serde_json::from_slice(&response.body).map_err(|_| bad("invalid cloud token response"))?;
    let valid =
        |s: &str| !s.is_empty() && s.len() <= 16 * 1024 && s.bytes().all(|b| b.is_ascii_graphic());
    if !v.token_type.eq_ignore_ascii_case("bearer")
        || !valid(&v.access_token)
        || v.refresh_token.as_ref().is_some_and(|s| !valid(s))
        || !(1..=86400).contains(&v.expires_in)
    {
        return Err(bad("invalid cloud credentials"));
    }
    Ok(Token {
        access: v.access_token,
        refresh: v.refresh_token,
        expires: Instant::now() + Duration::from_secs(v.expires_in.saturating_sub(30)),
    })
}

fn account_binding(registration: &Registration, access: &str) -> io::Result<String> {
    let provider = registration.provider;
    let endpoint = match provider {
        Provider::GoogleDrive => {
            "https://www.googleapis.com/drive/v3/about?fields=user(permissionId)"
        }
        Provider::OneDrive if registration.onedrive_archive => {
            "https://graph.microsoft.com/v1.0/me/drive?$select=id,driveType"
        }
        Provider::OneDrive => {
            "https://graph.microsoft.com/v1.0/me/drive/special/approot?$select=id,parentReference"
        }
    };
    let url = Url::parse(endpoint).map_err(|_| bad("invalid cloud account URL"))?;
    let res = call("GET", &url, &[], Some(access), Body::None, 65536, None)?;
    if res.status != 200 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cloud app storage unavailable",
        ));
    }
    let val: serde_json::Value =
        serde_json::from_slice(&res.body).map_err(|_| bad("invalid cloud account response"))?;
    let field = |path| {
        val.pointer(path)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or_else(|| bad("cloud account identity missing"))
    };
    match provider {
        Provider::GoogleDrive => Ok(field("/user/permissionId")?.to_owned()),
        Provider::OneDrive if registration.onedrive_archive => {
            if field("/driveType")? != "personal" {
                return Err(bad("only OneDrive Personal archive accounts are supported"));
            }
            let drive = field("/id")?;
            if !onedrive_archive::safe_id(drive) {
                return Err(bad("invalid OneDrive archive drive identity"));
            }
            Ok(drive.to_owned())
        }
        Provider::OneDrive => {
            let item = field("/id")?;
            let drive = field("/parentReference/driveId")?;
            // Length prefix prevents any separator in either opaque ID from aliasing.
            Ok(format!("{}:{drive}{item}", drive.len()))
        }
    }
}

#[derive(Clone)]
pub struct Session {
    registration: Registration,
    binding: String,
    token: Arc<Mutex<Token>>,
}

impl Session {
    pub fn provider(&self) -> Provider {
        self.registration.provider
    }
    fn access(&self, rejected: Option<&str>) -> io::Result<String> {
        let mut token = self
            .token
            .lock()
            .map_err(|_| bad("cloud token state unavailable"))?;
        if Instant::now() < token.expires && rejected != Some(&token.access) {
            return Ok(token.access.clone());
        }
        let refresh = token.refresh.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::PermissionDenied, "cloud sign-in expired")
        })?;
        let mut next = exchange(
            &self.registration,
            &[("grant_type", "refresh_token"), ("refresh_token", refresh)],
        )?;
        if account_binding(&self.registration, &next.access)? != self.binding {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "cloud account changed",
            ));
        }
        if next.refresh.is_none() {
            next.refresh = token.refresh.take();
        }
        *token = next;
        Ok(token.access.clone())
    }

    pub(super) fn request(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response> {
        if !valid_https(url) || url.host_str() != Some(self.provider().api_host()) {
            return Err(bad("unexpected cloud API origin"));
        }
        let access = self.access(None)?;
        let body = body.map_or(Body::None, Body::Object);
        let response = call(method, url, headers, Some(&access), body, cap, rate)?;
        // Only replay a request definitely rejected before authorization.
        if response.status == 401 {
            return call(
                method,
                url,
                headers,
                Some(&self.access(Some(&access))?),
                body,
                cap,
                rate,
            );
        }
        Ok(response)
    }

    pub(super) fn request_unauthed(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response> {
        let allowed_host = url.host_str().is_some_and(|host| {
            host == "storage.live.com"
                || host.ends_with(".storage.live.com")
                || host == "files.1drv.com"
                || host.ends_with(".files.1drv.com")
        });
        if self.provider() != Provider::OneDrive
            || !valid_https(url)
            || !allowed_host
            || method != "GET"
        {
            return Err(bad("unexpected OneDrive content origin"));
        }
        call(
            method,
            url,
            headers,
            None,
            body.map_or(Body::None, Body::Object),
            cap,
            rate,
        )
    }
}

pub(super) struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

fn valid_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.has_host()
}
#[derive(Clone, Copy)]
enum Body<'a> {
    None,
    Form(&'a str),
    Object(&'a [u8]),
}
fn config_line(out: &mut impl Write, key: &str, val: &str) -> io::Result<()> {
    if val.chars().any(char::is_control) {
        return Err(bad("invalid cloud transfer parameter"));
    }
    writeln!(
        out,
        "{key} = \"{}\"",
        val.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

fn call(
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    bearer: Option<&str>,
    body: Body<'_>,
    cap: usize,
    rate: Option<u64>,
) -> io::Result<Response> {
    call_with_range(method, url, headers, bearer, body, cap, rate).map(|(response, _)| response)
}

fn call_with_range(
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    bearer: Option<&str>,
    body: Body<'_>,
    cap: usize,
    rate: Option<u64>,
) -> io::Result<(Response, Option<String>)> {
    if !valid_https(url)
        || !matches!(method, "GET" | "POST" | "PUT" | "PATCH")
        || cap > 32 * 1024 * 1024
        || rate == Some(0)
    {
        return Err(bad("invalid cloud transfer"));
    }
    let mut cfg = Vec::new();
    // Signed URL, authorization headers and OAuth credentials must not be in argv.
    config_line(&mut cfg, "url", url.as_str())?;
    if let Some(token) = bearer {
        config_line(
            &mut cfg,
            "header",
            &format!("Authorization: Bearer {token}"),
        )?;
    }
    for (name, value) in headers {
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("host")
        {
            return Err(bad("invalid cloud transfer header"));
        }
        config_line(&mut cfg, "header", &format!("{name}: {value}"))?;
    }
    let mut upload = None;
    let length = match body {
        Body::None => 0,
        Body::Form(form) => {
            config_line(&mut cfg, "data-raw", form)?;
            form.len()
        }
        Body::Object(data) => {
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(data)?;
            file.flush()?;
            config_line(
                &mut cfg,
                "upload-file",
                file.path()
                    .to_str()
                    .ok_or_else(|| bad("invalid temp path"))?,
            )?;
            config_line(&mut cfg, "header", "Expect:")?;
            upload = Some(file);
            data.len()
        }
    };
    let timeout = 60 + rate.map_or(0, |r| ((cap + length) as u64).div_ceil(r).min(180));
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.env_remove("SSLKEYLOGFILE").arg("--disable").args([
        "--silent",
        "--globoff",
        "--proto",
        "=https",
        "--max-redirs",
        "0",
        "--connect-timeout",
        "12",
        "--max-time",
        &timeout.to_string(),
        "--request",
        method,
        "--fail",
        "--include",
        "--suppress-connect-headers",
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ]);
    if let Some(r) = rate {
        cmd.args(["--limit-rate", &r.to_string()]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let write = child.stdin.take().unwrap().write_all(&cfg);
    let result = if write.is_ok() {
        bounded(child.stdout.take().unwrap(), cap + 64 * 1024 + 4)
    } else {
        Err(bad("cloud transport request failed"))
    };
    if result.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait()?;
    drop(upload);
    let data = result?;
    parse_transfer_with_range(&data, cap, exit.success(), exit.code())
}

#[cfg(test)]
fn parse_transfer(
    data: &[u8],
    cap: usize,
    success: bool,
    exit: Option<i32>,
) -> io::Result<Response> {
    parse_transfer_with_range(data, cap, success, exit).map(|(response, _)| response)
}

fn parse_transfer_with_range(
    data: &[u8],
    cap: usize,
    success: bool,
    exit: Option<i32>,
) -> io::Result<(Response, Option<String>)> {
    let n = data
        .len()
        .checked_sub(4)
        .ok_or_else(|| bad("cloud status unavailable"))?;
    if data[n] != b'\n' {
        return Err(bad("cloud status unavailable"));
    }
    let status: u16 = std::str::from_utf8(&data[n + 1..])
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|s| (100..=599).contains(s))
        .ok_or_else(|| bad("cloud response status invalid"))?;
    if !success {
        // With --fail, curl versions differ in whether they include error headers.
        // Object/data callers get only the HTTP status, never error page content.
        if exit == Some(22) && status >= 400 {
            return Ok((
                Response {
                    status,
                    body: Vec::new(),
                    location: None,
                },
                None,
            ));
        }
        return Err(bad("cloud transport failed"));
    }
    let mut body = &data[..n];
    let mut header_bytes = 0;
    loop {
        let room = (64usize * 1024)
            .saturating_sub(header_bytes)
            .min(body.len());
        let end = body[..room]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| bad("cloud response headers invalid or too large"))?;
        let head = &body[..end];
        header_bytes += end + 4;
        body = &body[end + 4..];
        let mut lines = head
            .split(|&b| b == b'\n')
            .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let code = lines
            .next()
            .filter(|l| l.starts_with(b"HTTP/"))
            .and_then(|l| l.split(|&c| c == b' ').nth(1))
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|v| v.parse::<u16>().ok())
            .ok_or_else(|| bad("invalid cloud response header status"))?;
        if (100..=199).contains(&code) {
            continue;
        }
        if code != status || body.len() > cap {
            return Err(bad("unexpected status or oversized cloud response"));
        }
        let mut location = None;
        let mut content_range = None;
        let mut encoding = false;
        for line in lines {
            let i = line
                .iter()
                .position(|&b| b == b':')
                .ok_or_else(|| bad("invalid cloud response header"))?;
            if line[..i].eq_ignore_ascii_case(b"location") {
                let value = std::str::from_utf8(&line[i + 1..])
                    .map_err(|_| bad("invalid cloud Location"))?
                    .trim();
                if value.is_empty()
                    || value.len() > 16384
                    || value.chars().any(char::is_control)
                    || location.replace(value.to_owned()).is_some()
                {
                    return Err(bad("ambiguous cloud Location"));
                }
            } else if line[..i].eq_ignore_ascii_case(b"content-range") {
                let value = std::str::from_utf8(&line[i + 1..])
                    .map_err(|_| bad("invalid cloud Content-Range"))?
                    .trim();
                if value.is_empty()
                    || value.len() > 96
                    || value.chars().any(char::is_control)
                    || content_range.replace(value.to_owned()).is_some()
                {
                    return Err(bad("ambiguous cloud Content-Range"));
                }
            } else if status == 206 && line[..i].eq_ignore_ascii_case(b"content-encoding") {
                let value = std::str::from_utf8(&line[i + 1..])
                    .map_err(|_| bad("invalid cloud Content-Encoding"))?
                    .trim();
                if encoding || !value.eq_ignore_ascii_case("identity") {
                    return Err(bad("unexpected cloud ranged Content-Encoding"));
                }
                encoding = true;
            }
        }
        return Ok((
            Response {
                status,
                body: body.to_vec(),
                location,
            },
            content_range,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pkce_s256_matches_rfc_7636() {
        assert_eq!(
            base64url(&Sha256::digest(
                b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
            )),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
    #[test]
    fn callback_requires_current_state_exact_route_and_host() {
        let cb = "http://127.0.0.1:32156/oauth/maltoria";
        for path in [
            "/?state=nonce&code=a",
            "/oauth/maltoria?state=no&code=a",
            "/oauth/maltoria?state=nonce&state=nonce&code=a",
        ] {
            assert!(
                parse_callback(
                    &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:32156\r\n\r\n"),
                    cb,
                    "nonce"
                )
                .is_none()
            );
        }
        assert_eq!(parse_callback("GET /oauth/maltoria?code=one%2Btwo&state=nonce HTTP/1.1\r\nHost: 127.0.0.1:32156\r\n\r\n",
                                  cb, "nonce").unwrap().unwrap(), "one+two");
        assert!(
            parse_callback(
                "GET /oauth/maltoria?code=one&state=nonce HTTP/1.1\r\nHost: other.example\r\n\r\n",
                cb,
                "nonce"
            )
            .is_none()
        );
    }
    #[test]
    fn errors_are_not_success_and_binary_body_is_bounded() {
        assert!(parse_transfer(b"HTTP/2 200\r\n\r\n1234\n200", 3, true, Some(0)).is_err());
        assert_eq!(
            parse_transfer(b"\n404", 0, false, Some(22)).unwrap().status,
            404
        );
        assert!(parse_transfer(b"\n000", 0, false, Some(7)).is_err());
        assert_eq!(
            parse_transfer(
                b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200\r\n\r\n\0\xff\n\n200",
                3,
                true,
                Some(0)
            )
            .unwrap()
            .body,
            b"\0\xff\n"
        );
        for status in [200, 302] {
            let transfer = format!(
                "HTTP/2 {status}\r\nLocation: https://x.files.1drv.com/?secret=redacted\r\n\r\n\n{status}"
            );
            assert_eq!(
                parse_transfer(transfer.as_bytes(), 0, true, Some(0))
                    .unwrap()
                    .location
                    .as_deref(),
                Some("https://x.files.1drv.com/?secret=redacted")
            );
        }
        assert!(
            parse_transfer(
                b"HTTP/2 200\r\nLocation: one\r\nLocation: two\r\n\r\n\n200",
                0,
                true,
                Some(0)
            )
            .is_err()
        );
    }
    #[test]
    fn curl_config_escapes_without_allowing_new_options() {
        let mut cfg = Vec::new();
        assert!(config_line(&mut cfg, "header", "hi\nverbose").is_err());
        config_line(&mut cfg, "header", "quoted\\\"").unwrap();
        assert_eq!(cfg, b"header = \"quoted\\\\\\\"\"\n");
    }
}
