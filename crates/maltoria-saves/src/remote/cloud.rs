//! Desktop OAuth and deliberately small HTTPS transport for explicit cloud backups.
use super::{bad, bounded};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, ToSocketAddrs},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;
use uuid::Uuid;

mod onedrive_archive;
pub mod persist;
pub use onedrive_archive::{
    ArchiveAuthorization, ArchiveHttpResponse, ArchiveRegistration, ArchiveSession,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    GoogleDrive,
    OneDrive,
}

/// Non-sensitive provider outcomes suitable for a localized sign-in message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoogleAuthIssue {
    WrongAccount,
    ApiDisabled,
    Declined,
}

impl std::fmt::Display for GoogleAuthIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::WrongAccount => "personal client requires its creator's account",
            Self::ApiDisabled => "Google Drive API not enabled",
            Self::Declined => "Google access not granted",
        })
    }
}
impl std::error::Error for GoogleAuthIssue {}
impl GoogleAuthIssue {
    pub fn from_io(err: &io::Error) -> Option<Self> {
        err.get_ref()?.downcast_ref::<Self>().copied()
    }
    pub fn error(self) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, self)
    }
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "client_user_mismatch" => Some(Self::WrongAccount),
            "access_denied" => Some(Self::Declined),
            _ => None,
        }
    }
    pub fn from_response(status: u16, body: &[u8]) -> Option<Self> {
        if body.len() > 65_536 || !(400..500).contains(&status) {
            return None;
        }
        let val: serde_json::Value = serde_json::from_slice(body).ok()?;
        if let Some(code) = val["error"].as_str() {
            return Self::from_code(code);
        }
        if status == 403
            && (val
                .pointer("/error/errors")
                .and_then(|a| a.as_array())
                .is_some_and(|a| a.iter().any(|e| e["reason"] == "accessNotConfigured"))
                || val
                    .pointer("/error/details")
                    .and_then(|a| a.as_array())
                    .is_some_and(|a| a.iter().any(|e| e["reason"] == "SERVICE_DISABLED")))
        {
            return Some(Self::ApiDisabled);
        }
        None
    }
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
    /// The desktop UI supplies the user's imported registration. There is no
    /// fallback to publisher or environment credentials for Google.
    pub fn google_desktop(id: String, desktop_secret: String) -> Self {
        Self {
            provider: Provider::GoogleDrive,
            id,
            desktop_secret: Some(desktop_secret),
            onedrive_archive: false,
        }
    }

    pub fn configured(provider: Provider) -> io::Result<Self> {
        if provider != Provider::OneDrive {
            return Err(bad("Google requires a user-provided desktop client"));
        }
        let id = std::env::var("MALTORIA_ONEDRIVE_CLIENT_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| option_env!("MALTORIA_ONEDRIVE_CLIENT_ID").map(str::to_owned))
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 512
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .ok_or_else(|| bad("cloud OAuth app registration unavailable"))?;
        Ok(Self {
            provider,
            id,
            desktop_secret: None,
            onedrive_archive: false,
        })
    }

    pub fn start(
        self,
        received: &'static str,
        rejected: &'static str,
    ) -> io::Result<Authorization> {
        self.start_with_policy(received, rejected, false)
    }

    fn role(&self) -> persist::Role {
        match self.provider {
            Provider::GoogleDrive => persist::Role::GoogleSaves,
            Provider::OneDrive if self.onedrive_archive => persist::Role::OneDriveArchives,
            Provider::OneDrive => persist::Role::OneDriveSaves,
        }
    }
    fn data_scope(&self) -> &'static str {
        match self.role() {
            persist::Role::OneDriveArchives => "https://graph.microsoft.com/Files.Read",
            persist::Role::OneDriveSaves => "https://graph.microsoft.com/Files.ReadWrite.AppFolder",
            _ => Provider::GoogleDrive.endpoints().2,
        }
    }
    pub fn start_with_policy(
        self,
        received: &'static str,
        rejected: &'static str,
        remember: bool,
    ) -> io::Result<Authorization> {
        let ticket = persist::Ticket::new(self.role(), &self.id, remember)?;
        let listeners = callback_listeners(self.provider)?;
        let port = listeners[0].local_addr()?.port();
        let callback = match self.provider {
            Provider::GoogleDrive => format!("http://127.0.0.1:{port}/"),
            // Entra explicitly ignores dynamic ports for a registered localhost
            // native redirect. Claim every address localhost resolves to before consent.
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
                &if self.provider == Provider::OneDrive && remember {
                    format!("{} offline_access", self.data_scope())
                } else {
                    self.data_scope().to_owned()
                },
            )
            .append_pair("state", &state)
            .append_pair(
                "code_challenge",
                &base64url(&Sha256::digest(verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair(
                "prompt",
                if self.provider == Provider::GoogleDrive && remember {
                    "consent select_account"
                } else {
                    "select_account"
                },
            );
        if self.provider == Provider::GoogleDrive {
            url.query_pairs_mut()
                .append_pair("access_type", if remember { "offline" } else { "online" })
                .append_pair("include_granted_scopes", "false");
        }
        Ok(Authorization {
            registration: self,
            ticket,
            expected: None,
            listeners,
            callback,
            state,
            verifier,
            url,
            received,
            rejected,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }
    /// Cold restoration silently reattests identity with the original provider.
    pub fn restore(&self, expected: Option<&str>, permit_saved_login: bool) -> io::Result<Option<Session>> {
        let Some((binding, lease)) =
            persist::Ticket::new(self.role(), &self.id, permit_saved_login)?.restore(expected)?
        else {
            return Ok(None);
        };
        let token = match lease.cached_access()? {
            Some((access, expires)) => Token {
                bound: true,
                access,
                refresh: None,
                expires,
            },
            None => Token {
                bound: false,
                access: String::new(),
                refresh: None,
                expires: Instant::now(),
            },
        };
        let session = Session {
            registration: self.clone(),
            binding,
            lease,
            token: Arc::new(Mutex::new(token)),
        };
        session.access(None)?;
        Ok(Some(session))
    }
}

fn callback_listeners(provider: Provider) -> io::Result<Vec<TcpListener>> {
    let addresses: std::collections::BTreeSet<IpAddr> = match provider {
        Provider::GoogleDrive => [Ipv4Addr::LOCALHOST.into()].into_iter().collect(),
        Provider::OneDrive => ("localhost", 0)
            .to_socket_addrs()?
            .map(|a| a.ip())
            .collect(),
    };
    if addresses.is_empty() || addresses.iter().any(|a| !a.is_loopback()) {
        return Err(bad("localhost does not resolve exclusively to loopback"));
    }
    // Browsers may resolve localhost themselves, independently of libc. Also
    // reserve canonical loopbacks when the family is available on this host.
    let mut candidates = addresses.clone();
    if provider == Provider::OneDrive {
        candidates.extend([
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ]);
    }
    // Reserve all resolved interfaces on the same ephemeral port. Do not leave
    // a half-bound hostname behind if another family cannot be claimed.
    for _ in 0..6 {
        let mut listeners = Vec::new();
        let mut port = 0;
        let mut unavailable = 0;
        for addr in &candidates {
            match TcpListener::bind((*addr, port)) {
                Ok(listener) => {
                    listener.set_nonblocking(true)?;
                    port = listener.local_addr()?.port();
                    listeners.push(listener);
                }
                Err(e)
                    if !addresses.contains(addr)
                        && (e.kind() == io::ErrorKind::AddrNotAvailable
                            || matches!(
                                e.raw_os_error(),
                                Some(libc::EAFNOSUPPORT) | Some(libc::EPROTONOSUPPORT)
                            )) =>
                {
                    unavailable += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => break,
                Err(e) => return Err(e),
            }
        }
        if listeners.len() + unavailable == candidates.len() {
            return Ok(listeners);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "cloud callback port unavailable",
    ))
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
    ticket: persist::Ticket,
    expected: Option<String>,
    registration: Registration,
    listeners: Vec<TcpListener>,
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
            for listener in &self.listeners {
                match listener.accept() {
                    Ok((mut stream, peer)) if peer.ip().is_loopback() => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let Ok(Some(reply)) =
                            callback_code(&mut stream, &self.callback, &self.state)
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
                        if cancelled() {
                            break;
                        }
                        let before_attempt = || {
                            if cancelled() {
                                return Err(io::Error::new(
                                    io::ErrorKind::Interrupted,
                                    "cloud sign-in cancelled",
                                ));
                            }
                            self.ticket.check()
                        };
                        let mut token = exchange(
                            &self.registration,
                            &[
                                ("grant_type", "authorization_code"),
                                ("code", &code.value),
                                ("redirect_uri", &self.callback),
                                ("code_verifier", &self.verifier),
                            ],
                            code.google_scope,
                            &before_attempt,
                        )?;
                        if cancelled() {
                            break;
                        }
                        let binding =
                            account_binding(&self.registration, &token.access, &before_attempt)?;
                        if cancelled() {
                            break;
                        }
                        if self.expected.as_deref().is_some_and(|a| a != binding) {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "cloud sign-in used a different account",
                            ));
                        }
                        let lease = self.ticket.bind(&binding, token.refresh.as_deref())?;
                        lease.cache_access(&token.access, token.expires)?;
                        token.bound = true;
                        return Ok(Session {
                            lease,
                            binding,
                            registration: self.registration,
                            token: Arc::new(Mutex::new(token)),
                        });
                    }
                    Ok(_) => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(io::Error::new(
            if cancelled() {
                io::ErrorKind::Interrupted
            } else {
                io::ErrorKind::TimedOut
            },
            "cloud sign-in timed out or was cancelled",
        ))
    }
}

struct CallbackCode {
    value: String,
    // Only a state-checked Google callback can attest to the requested scope.
    google_scope: bool,
}

fn callback_code(
    stream: &mut TcpStream,
    callback: &str,
    state: &str,
) -> io::Result<Option<io::Result<CallbackCode>>> {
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
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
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

fn parse_callback(request: &str, callback: &str, state: &str) -> Option<io::Result<CallbackCode>> {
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
    let mut scope = None;
    let google = callback.starts_with("http://127.0.0.1:");
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match k.as_ref() {
            "state" => &mut got_state,
            "code" => &mut code,
            "error" => &mut error,
            "scope" if google => &mut scope,
            _ => continue,
        };
        if slot.replace(v.into_owned()).is_some() {
            return None;
        }
    }
    if got_state.as_deref() != Some(state) {
        return None;
    }
    if let Some(code) = error {
        let issue = google.then(|| GoogleAuthIssue::from_code(&code)).flatten();
        return Some(Err(issue.map(GoogleAuthIssue::error).unwrap_or_else(
            || {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "cloud authorization declined",
                )
            },
        )));
    }
    if scope
        .as_deref()
        .is_some_and(|s| !valid_save_scope(Some(s), false))
    {
        return Some(Err(bad("unexpected Google save authorization scope")));
    }
    Some(
        code.filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
            .map(|value| CallbackCode {
                value,
                google_scope: scope.is_some(),
            })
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
    // A refreshed grant may be retained while its identity probe is retried.
    bound: bool,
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
    scope: Option<String>,
}

fn valid_save_scope(scope: Option<&str>, previously_attested: bool) -> bool {
    scope.map_or(previously_attested, |s| {
        s.split_ascii_whitespace()
            .eq([Provider::GoogleDrive.endpoints().2])
    })
}

// Only existing append-only appDataFolder operations; never delete, patch,
// trash, or update an existing file's contents. PUT is resumable-upload only.
fn allowed_google_save_request(method: &str, url: &Url) -> bool {
    let upload = url.path() == "/upload/drive/v3/files";
    match method {
        "GET" => url.path() == "/drive/v3/files" || url.path().starts_with("/drive/v3/files/"),
        "POST" => upload,
        "PUT" => {
            upload
                && url
                    .query_pairs()
                    .any(|(k, v)| k == "upload_id" && !v.is_empty())
        }
        _ => false,
    }
}

#[derive(Debug)]
pub struct TokenUnavailable {
    pub status: u16,
    pub retry_after: Option<u64>,
}
impl std::fmt::Display for TokenUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authorization service temporarily unavailable")
    }
}
impl std::error::Error for TokenUnavailable {}
impl TokenUnavailable {
    fn response(status: u16, retry_after: Option<u64>) -> io::Result<()> {
        if matches!(status, 408 | 429 | 500..=599) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, Self {status,retry_after}));
        }
        Ok(())
    }
}

fn exchange(
    reg: &Registration,
    fields: &[(&str, &str)],
    attested_scope: bool,
    before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<Token> {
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
        before_attempt,
    )?;
    TokenUnavailable::response(response.status, response.retry_after)?;
    if response.status != 200 {
        if reg.provider == Provider::GoogleDrive
            && let Some(issue) = GoogleAuthIssue::from_response(response.status, &response.body)
        {
            return Err(issue.error());
        }
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cloud authorization rejected",
        ));
    }
    let v: WireToken =
        serde_json::from_slice(&response.body).map_err(|_| bad("invalid cloud token response"))?;
    if reg.provider == Provider::GoogleDrive {
        // An initial callback or token response must attest to exactly appdata.
        // An unchanged scope may be omitted on refresh (RFC 6749). Never accept
        // an explicit broader grant, even after a narrow callback.
        if !valid_save_scope(v.scope.as_deref(), attested_scope) {
            return Err(persist::reauthorize());
        }
    }
    if reg.provider == Provider::OneDrive
        && !valid_microsoft_scope(v.scope.as_deref(), reg.data_scope(), attested_scope)
    {
        return Err(persist::reauthorize());
    }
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
        bound: false,
        access: v.access_token,
        refresh: v.refresh_token,
        expires: Instant::now() + Duration::from_secs(v.expires_in.saturating_sub(30)),
    })
}

fn valid_microsoft_scope(raw: Option<&str>, wanted: &str, previous: bool) -> bool {
    let Some(raw) = raw else { return previous };
    // Identity OAuth scopes are not asked for. Only the selected data scope
    // plus the non-data offline_access scope may be present.
    let wanted = wanted
        .strip_prefix("https://graph.microsoft.com/")
        .unwrap_or(wanted);
    let mut data = false;
    let mut offline = false;
    for scope in raw.split_ascii_whitespace() {
        let scope = scope
            .strip_prefix("https://graph.microsoft.com/")
            .unwrap_or(scope);
        if scope.eq_ignore_ascii_case(wanted) && !data {
            data = true
        } else if scope.eq_ignore_ascii_case("offline_access") && !offline {
            offline = true
        } else {
            return false;
        }
    }
    data
}

fn account_binding(
    registration: &Registration,
    access: &str,
    before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<String> {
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
    let res = call(
        "GET",
        &url,
        &[],
        Some(access),
        Body::None,
        65536,
        None,
        before_attempt,
    )?;
    TokenUnavailable::response(res.status, res.retry_after)?;
    if res.status != 200 {
        if provider == Provider::GoogleDrive
            && let Some(issue) = GoogleAuthIssue::from_response(res.status, &res.body)
        {
            return Err(issue.error());
        }
        return Err(io::Error::new(
            if matches!(res.status, 429 | 500..=599) {
                io::ErrorKind::WouldBlock
            } else {
                io::ErrorKind::PermissionDenied
            },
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
    lease: persist::Lease,
    registration: Registration,
    binding: String,
    token: Arc<Mutex<Token>>,
}

impl Session {
    pub fn provider(&self) -> Provider {
        self.registration.provider
    }
    pub fn remembered(&self) -> bool {
        self.lease.remembered()
    }
    pub fn account(&self) -> &str {
        &self.binding
    }
    fn access(&self, rejected: Option<&str>) -> io::Result<String> {
        self.lease.check()?;
        let mut token = self
            .token
            .lock()
            .map_err(|_| bad("cloud token state unavailable"))?;
        if !token.bound
            || Instant::now() >= token.expires
            || rejected == Some(token.access.as_str())
        {
            let local = token.refresh.clone();
            self.lease.refresh(local.as_deref(), |prior| {
                if let Some((cached, expires)) = self.lease.cached_access()?
                    && rejected != Some(cached.as_str())
                    && Instant::now() < expires
                {
                    *token = Token {
                        bound: true,
                        access: cached,
                        refresh: Some(prior.to_owned()),
                        expires,
                    };
                    return Ok(((), None));
                }
                let mut next = self.lease.take_candidate(prior)?;
                if !next.as_ref().is_some_and(|v| Instant::now() < v.expires) {
                    let basis = next.as_ref().map_or(prior, |v| v.refresh.as_str());
                    match exchange(
                        &self.registration,
                        &[
                            ("grant_type", "refresh_token"),
                            ("refresh_token", basis),
                            ("scope", self.registration.data_scope()),
                        ],
                        true,
                        &|| self.lease.check(),
                    ) {
                        Ok(rotated) => {
                            next = Some(persist::Candidate {
                                access: rotated.access,
                                expires: rotated.expires,
                                refresh: rotated.refresh.unwrap_or_else(|| basis.to_owned()),
                            })
                        }
                        Err(e) => {
                            if let Some(v) = next
                                && !persist::needs_reauthorization(&e)
                            {
                                self.lease.park_candidate(prior, v)?;
                            }
                            return Err(e);
                        }
                    }
                }
                let next = next.ok_or_else(persist::reauthorize)?;
                match account_binding(&self.registration, &next.access, &|| self.lease.check()) {
                    Ok(account) if account == self.binding => (),
                    Ok(_) => return Err(persist::reauthorize()),
                    Err(e) => {
                        if !persist::needs_reauthorization(&e) {
                            let mut next = next;
                            if e.kind()==io::ErrorKind::PermissionDenied {
                                // Keep a rotated refresh token but never replay a rejected access token.
                                next.expires = Instant::now();
                            }
                            self.lease.park_candidate(prior, next)?;
                        }
                        return Err(e);
                    }
                }
                self.lease.check()?;
                let rotated = (next.refresh != prior).then(|| next.refresh.clone());
                self.lease.cache_access(&next.access, next.expires)?;
                *token = Token {
                    bound: true,
                    access: next.access,
                    refresh: Some(next.refresh),
                    expires: next.expires,
                };
                Ok(((), rotated))
            })?;
        }
        self.lease.cache_access(&token.access, token.expires)?;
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
        self.request_with_retry(method, url, headers, body, cap, rate, true)
    }

    /// Archive reads use a single transport attempt so the GPUI transfer loop
    /// owns the retry budget and 429/503 waits are not multiplied.
    pub(super) fn request_once(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
    ) -> io::Result<Response> {
        self.request_with_retry(method, url, headers, body, cap, rate, false)
    }

    fn request_with_retry(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
        retry_transient: bool,
    ) -> io::Result<Response> {
        if !valid_https(url)
            || url.host_str() != Some(self.provider().api_host())
            || (self.provider() == Provider::GoogleDrive
                && !allowed_google_save_request(method, url))
        {
            return Err(bad("unexpected cloud API origin"));
        }
        let access = self.access(None)?;
        let body = body.map_or(Body::None, Body::Object);
        let run = |token: &str| {
            let send = || {
                call(method, url, headers, Some(token), body, cap, rate, &|| {
                    self.lease.check()
                })
            };
            if retry_transient && self.provider() == Provider::OneDrive && method == "GET" {
                retry_graph_get(send)
            } else {
                send()
            }
        };
        let response = run(&access)?;
        // Only replay a request definitely rejected before authorization.
        if response.status == 401 {
            return run(&self.access(Some(&access))?);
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
        let allowed_host = onedrive_content_origin(url);
        if self.provider() != Provider::OneDrive
            || !valid_https(url)
            || !allowed_host
            || method != "GET"
        {
            return Err(bad("unexpected OneDrive content origin"));
        }
        retry_graph_get(|| {
            call(
                method,
                url,
                headers,
                None,
                body.map_or(Body::None, Body::Object),
                cap,
                rate,
                &|| self.lease.check(),
            )
        })
    }
}

pub(super) struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
    pub upload_range: Option<String>,
    pub retry_after: Option<u64>,
}

pub(super) fn onedrive_content_origin(url: &Url) -> bool {
    valid_https(url)
        && url.host_str().is_some_and(|host| {
            // The personal SharePoint-backed endpoint is a specific service origin.
            // Do not trust sibling tenant hosts, share links, or arbitrary redirects.
            host == "my.microsoftpersonalcontent.com"
                || ["files.1drv.com", "storage.live.com"]
                    .iter()
                    .any(|&domain| {
                        host == domain
                            || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
                    })
        })
}

/// Accept continuation only for the pinned Graph collection. Rebuild from the
/// trusted path; the only input forwarded verbatim is the opaque query string.
pub fn graph_continuation(base: &Url, next: &str) -> io::Result<Url> {
    if next.len() > 8192
        || next.chars().any(char::is_control)
        || !valid_https(base)
        || base.host_str() != Some("graph.microsoft.com")
    {
        return Err(bad("invalid Graph continuation"));
    }
    let (target, _) = next
        .split_once('?')
        .ok_or_else(|| bad("missing Graph continuation query"))?;
    let raw = target
        .strip_prefix("https://graph.microsoft.com/")
        .ok_or_else(|| bad("unexpected Graph continuation origin"))?;
    let url = Url::parse(next).map_err(|_| bad("invalid Graph continuation"))?;
    let query = url
        .query()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| bad("empty Graph continuation"))?;
    if !valid_https(&url)
        || base.origin() != url.origin()
        || !raw
            .split('/')
            .map(|s| percent_encoding::percent_decode_str(s).collect::<Vec<_>>())
            .eq(base
                .path()
                .trim_start_matches('/')
                .split('/')
                .map(|s| s.as_bytes().to_vec()))
    {
        return Err(bad("unexpected Graph continuation collection"));
    }
    let mut result = base.clone();
    result.set_query(Some(query));
    Ok(result)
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
pub(super) fn config_line(out: &mut impl Write, key: &str, val: &str) -> io::Result<()> {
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
    before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<Response> {
    call_with_range(
        method,
        url,
        headers,
        bearer,
        body,
        cap,
        rate,
        before_attempt,
    )
    .map(|(response, _)| response)
}

/// Archive reads share the bounded transport with Graph but do not retry here;
/// the GPUI transfer loop owns that budget. OAuth grants never retry.
pub fn google_archive_request(
    url: &Url,
    token: Option<&str>,
    range: Option<&str>,
    form: Option<&str>,
    cap: usize,
    before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<ArchiveHttpResponse> {
    if cap > 4 * 1024 * 1024 || !valid_https(url) {
        return Err(bad("invalid archive request"));
    }
    let mut headers = vec![("Accept-Encoding", "identity")];
    let mut content_range = None;
    let response = match (token, form) {
        (Some(access), None)
            if url.host_str() == Some("www.googleapis.com")
                && url.path().starts_with("/drive/v3/") =>
        {
            if let Some(value) = range {
                headers.push(("Range", value));
            }
            // Archive GETs are single-shot; GPUI transfer owns retries.
            {
                let (reply, extent) = call_with_range(
                    "GET",
                    url,
                    &headers,
                    Some(access),
                    Body::None,
                    cap,
                    None,
                    before_attempt,
                )?;
                content_range = extent;
                reply
            }
        }
        (None, Some(data))
            if url.as_str() == "https://oauth2.googleapis.com/token" && range.is_none() =>
        {
            headers.push(("Content-Type", "application/x-www-form-urlencoded"));
            call(
                "POST",
                url,
                &headers,
                None,
                Body::Form(data),
                cap,
                None,
                before_attempt,
            )?
        }
        _ => return Err(bad("unexpected archive destination")),
    };
    Ok(ArchiveHttpResponse {
        status: response.status,
        retry_after: response.retry_after,
        body: response.body,
        content_range,
        location: None,
    })
}

fn call_with_range(
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    bearer: Option<&str>,
    body: Body<'_>,
    cap: usize,
    rate: Option<u64>,
    before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<(Response, Option<String>)> {
    before_attempt()?;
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
    // Bound small control calls. Bulk transfers use an inactivity cutoff, not
    // a fixed wall clock that rejects a healthy slow connection.
    let bulk = headers
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("range"))
        || cap > 1024 * 1024
        || length > 1024 * 1024
        || rate.is_some();
    let curl = ["/usr/bin/curl", "/bin/curl", "/usr/local/bin/curl"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or_else(|| bad("curl unavailable"))?;
    let mut cmd = Command::new(curl);
    // Keep managed proxy and CA settings. Do not pass loader overrides or unrelated secrets.
    cmd.env_clear();
    for name in [
        "https_proxy",
        "HTTPS_PROXY",
        "all_proxy",
        "ALL_PROXY",
        "no_proxy",
        "NO_PROXY",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "LANG",
        "TMPDIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.env_remove("SSLKEYLOGFILE").arg("--disable").args([
        "--silent",
        "--globoff",
        "--proto",
        "=https",
        "--max-redirs",
        "0",
        "--connect-timeout",
        "12",
        "--speed-time",
        "60",
        "--speed-limit",
        "1",
        "--request",
        method,
        "--include",
        "--suppress-connect-headers",
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ]);
    if !bulk {
        cmd.args(["--max-time", "90"]);
    }
    if let Some(r) = rate {
        cmd.args(["--limit-rate", &r.to_string()]);
    }
    before_attempt()?;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // curl has no endpoint or credential until config reaches its stdin.
    if let Err(e) = before_attempt() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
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
    let (response, range) = parse_transfer_with_range(&data, cap, exit.success(), exit.code())?;
    if matches!(body, Body::Form(_)) && token_rejected(method, url, response.status, &data) {
        return Err(persist::reauthorize());
    }
    if matches!(
        url.host_str(),
        Some("www.googleapis.com" | "oauth2.googleapis.com")
    ) && let Some(issue) = google_http_issue(response.status, &data)
    {
        return Err(issue.error());
    }
    Ok((response, range))
}

// Fixed OAuth reasons only. Error bodies are still never returned.
fn token_rejected(method: &str, url: &Url, status: u16, data: &[u8]) -> bool {
    if method != "POST"
        || status != 400
        || !matches!(
            url.as_str(),
            "https://oauth2.googleapis.com/token"
                | "https://login.microsoftonline.com/consumers/oauth2/v2.0/token"
        )
    {
        return false;
    }
    error_payload(status, data)
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
        .is_some_and(|v| v["error"].as_str() == Some("invalid_grant"))
}
fn google_http_issue(status: u16, data: &[u8]) -> Option<GoogleAuthIssue> {
    if !(400..500).contains(&status) {
        return None;
    }
    GoogleAuthIssue::from_response(status, error_payload(status, data)?)
}
fn error_payload(status: u16, data: &[u8]) -> Option<&[u8]> {
    if data.len() > 65_536 {
        return None;
    }
    let mut payload = data.get(..data.len().checked_sub(4)?)?;
    loop {
        let boundary = payload.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = std::str::from_utf8(&payload[..boundary])
            .ok()?
            .lines()
            .next()?;
        let mut fields = head.split_ascii_whitespace();
        if !fields.next()?.starts_with("HTTP/") {
            return None;
        }
        let current = fields.next()?.parse::<u16>().ok()?;
        payload = &payload[boundary + 4..];
        if (100..200).contains(&current) {
            continue;
        }
        return (current == status).then_some(payload);
    }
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

/// Upper bound for a single transport-layer Retry-After wait. Longer delays
/// bubble out so the archive transfer / UI layer can decide.
const GRAPH_RETRY_AFTER_CAP_SECS: u64 = 6;

// curl --fail may omit error headers. Treat Retry-After only as a delay;
// never use response headers to select a destination.
fn http_retry_after(bytes: &[u8], status: u16) -> Option<u64> {
    if !matches!(status, 429 | 503) || bytes.len() > 64 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    for head in text.split("\r\n\r\n") {
        let mut lines = head.split("\r\n");
        let code = lines
            .next()?
            .split_ascii_whitespace()
            .nth(1)?
            .parse::<u16>()
            .ok()?;
        if code != status {
            continue;
        }
        let mut vals = lines
            .filter_map(|l| l.split_once(':'))
            .filter(|(n, _)| n.eq_ignore_ascii_case("retry-after"));
        let raw = vals.next()?.1.trim();
        if vals.next().is_some() {
            // Ambiguous duplicate headers → refuse to guess a delay.
            return Some(u64::MAX);
        }
        return Some(parse_retry_after_value(raw, SystemTime::now()).unwrap_or(u64::MAX));
    }
    None
}

/// Delta-seconds or IMF-fixdate → relative seconds. `None` / overflow → caller
/// treats as unusable (`u64::MAX`). Fractional remaining seconds round up so a
/// retry cannot fire before the advertised deadline.
fn parse_retry_after_value(raw: &str, now: SystemTime) -> Option<u64> {
    if let Ok(seconds) = raw.parse::<u64>() {
        return (seconds != u64::MAX).then_some(seconds);
    }
    let deadline = parse_imf_fixdate(raw)?;
    let wait = deadline.duration_since(now).ok()?;
    Some(ceil_duration_secs(wait))
}

fn ceil_duration_secs(wait: Duration) -> u64 {
    wait.as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0))
}

fn parse_imf_fixdate(value: &str) -> Option<SystemTime> {
    let rest = value.split_once(',')?.1.trim();
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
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
    let year: i32 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let tz = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !tz.eq_ignore_ascii_case("GMT") && !tz.eq_ignore_ascii_case("UTC") {
        return None;
    }
    let mut hm = time.split(':');
    let hour: u32 = hm.next()?.parse().ok()?;
    let min: u32 = hm.next()?.parse().ok()?;
    let sec: u32 = hm.next()?.parse().ok()?;
    if hm.next().is_some() || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m = month as i32;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as u32;
    let days = (era as i64) * 146_097 + doe as i64 - 719_468;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour as i64 * 3_600 + min as i64 * 60 + sec as i64)?;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).ok()?))
}

/// Short transport budget for non-archive Graph / Drive GETs. Caps at three
/// attempts and only auto-waits Retry-After ≤ 6s. Archive reads are single-shot
/// at this layer so the GPUI transfer loop owns one retry budget.
fn retry_graph_get(attempt: impl FnMut() -> io::Result<Response>) -> io::Result<Response> {
    retry_graph_get_with(
        attempt,
        |delay| std::thread::sleep(delay),
        transport_unit_jitter,
    )
}

fn retry_graph_get_with(
    mut attempt: impl FnMut() -> io::Result<Response>,
    mut sleep: impl FnMut(Duration),
    mut jitter: impl FnMut() -> f64,
) -> io::Result<Response> {
    for idx in 0..=2 {
        let response = attempt()?;
        if !matches!(response.status, 429 | 503) || idx == 2 {
            return Ok(response);
        }
        let wait = match response.retry_after {
            Some(delay_secs) if delay_secs > GRAPH_RETRY_AFTER_CAP_SECS => {
                // Longer cooldown: return rather than retry early.
                return Ok(response);
            }
            Some(delay_secs) => Duration::from_secs(delay_secs),
            None => graph_client_backoff(1 << idx, jitter()),
        };
        if !wait.is_zero() {
            sleep(wait);
        }
    }
    unreachable!()
}

/// Jittered client backoff when the provider did not send Retry-After.
fn graph_client_backoff(delay_secs: u64, jitter01: f64) -> Duration {
    let cap = Duration::from_secs(delay_secs.min(GRAPH_RETRY_AFTER_CAP_SECS));
    if cap.is_zero() {
        return Duration::ZERO;
    }
    let nanos = (cap.as_secs_f64() * jitter01.clamp(0.0, 1.0) * 1_000_000_000.0).round() as u64;
    Duration::from_nanos(nanos).min(cap)
}

fn transport_unit_jitter() -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut z = nanos ^ 0xA076_1D64_78BD_642F;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / ((1u64 << 53) as f64)
}

fn parse_transfer_with_range(
    data: &[u8],
    cap: usize,
    success: bool,
    exit: Option<i32>,
) -> io::Result<(Response, Option<String>)> {
    // A transport failure can end before an HTTP status exists (curl writes
    // 000), or after a successful status but before the body is complete.
    if !success {
        match exit {
            Some(28) => return Err(io::ErrorKind::TimedOut.into()),
            // Route changes can interrupt HTTP/2 framing or streams (16, 92),
            // TLS negotiation (35), HTTP/3 or QUIC (95, 96), or a proxy
            // handshake (97). Certificate verification (60) stays terminal.
            Some(5 | 6 | 7 | 16 | 18 | 35 | 52 | 55 | 56 | 92 | 95 | 96 | 97) => {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            _ => (),
        }
    }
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
    // Keep error headers for Retry-After. Never expose an error page as object bytes.
    if success && status >= 400 {
        return Ok((
            Response {
                status,
                body: Vec::new(),
                location: None,
                upload_range: None,
                retry_after: http_retry_after(&data[..n], status),
            },
            None,
        ));
    }
    if !success {
        // With --fail, curl versions differ in whether they include error headers.
        // Object/data callers get only the HTTP status, never error page content.
        if exit == Some(22) && status >= 400 {
            return Ok((
                Response {
                    status,
                    body: Vec::new(),
                    location: None,
                    upload_range: None,
                    retry_after: http_retry_after(&data[..n], status),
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
        let mut upload_range = None;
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
            } else if status == 308 && line[..i].eq_ignore_ascii_case(b"range") {
                let value = std::str::from_utf8(&line[i + 1..])
                    .map_err(|_| bad("invalid upload range"))?
                    .trim();
                if value.len() > 96 || upload_range.replace(value.to_owned()).is_some() {
                    return Err(bad("invalid upload range"));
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
            } else if (status == 200 || status == 206)
                && line[..i].eq_ignore_ascii_case(b"content-encoding")
            {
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
                upload_range,
                retry_after: None,
            },
            content_range,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_pinned_oauth_token_responses_signal_revocation_and_never_return_raw_body() {
        let wire=b"HTTP/2 400\r\n\r\n{\"error\":\"invalid_grant\",\"error_description\":\"synthetic diagnostic\"}\n400";
        let response = parse_transfer(wire, 65536, true, Some(0)).unwrap();
        assert!(response.body.is_empty());
        for p in [Provider::GoogleDrive, Provider::OneDrive] {
            let endpoint = Url::parse(p.endpoints().1).unwrap();
            assert!(token_rejected("POST", &endpoint, 400, wire));
            assert!(!token_rejected("POST", &endpoint, 429, wire));
            assert!(!token_rejected("POST", &endpoint, 503, wire));
            assert!(!token_rejected("GET", &endpoint, 400, wire));
        }
        let uncanceled = Url::parse(Provider::GoogleDrive.endpoints().1).unwrap();
        let stop = || {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "synthetic disconnect",
            ))
        };
        assert_eq!(
            google_archive_request(&uncanceled, None, None, Some("fixture"), 4096, &stop)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn byoc_save_tokens_require_exact_scope_and_no_destructive_methods() {
        let scope = Provider::GoogleDrive.endpoints().2;
        assert!(valid_save_scope(Some(scope), false));
        assert!(!valid_save_scope(None, false));
        assert!(valid_save_scope(None, true));
        for initial_or_refresh in [false, true] {
            assert!(!valid_save_scope(
                Some(&format!(
                    "{scope} https://www.googleapis.com/auth/drive.file"
                )),
                initial_or_refresh
            ));
        }
        let origin = Url::parse("https://www.googleapis.com/drive/v3/files/example").unwrap();
        for method in ["PUT", "POST", "PATCH", "DELETE"] {
            assert!(!allowed_google_save_request(method, &origin));
        }
        let upload = Url::parse("https://www.googleapis.com/upload/drive/v3/files").unwrap();
        assert!(!allowed_google_save_request("PUT", &upload));
        assert!(allowed_google_save_request(
            "PUT",
            &upload.join("?upload_id=session").unwrap()
        ));
        assert!(Registration::configured(Provider::GoogleDrive).is_err());
    }
    #[test]
    fn google_callback_scope_is_optional_but_must_never_be_broader() {
        let cb = "http://127.0.0.1:9000/";
        let request = |scope: &str| {
            format!("GET /?code=x&state=n{scope} HTTP/1.1\r\nHost: 127.0.0.1:9000\r\n\r\n")
        };
        assert!(
            !parse_callback(&request(""), cb, "n")
                .unwrap()
                .unwrap()
                .google_scope
        );
        assert!(
            parse_callback(
                &request("&scope=https://www.googleapis.com/auth/drive.appdata"),
                cb,
                "n"
            )
            .unwrap()
            .unwrap()
            .google_scope
        );
        assert!(
            parse_callback(
                &request("&scope=https://www.googleapis.com/auth/drive.file"),
                cb,
                "n"
            )
            .unwrap()
            .is_err()
        );
        assert!(parse_callback(&request("&scope=s&scope=t"), cb, "n").is_none());
    }
    #[test]
    fn google_sign_in_reasons_are_structural_and_sanitized() {
        let e = GoogleAuthIssue::from_response(
            400,
            br#"{"error":"client_user_mismatch","error_description":"private data"}"#,
        )
        .unwrap()
        .error();
        assert_eq!(
            GoogleAuthIssue::from_io(&e),
            Some(GoogleAuthIssue::WrongAccount)
        );
        assert!(!e.to_string().contains("private data"));
        assert_eq!(google_http_issue(403, b"HTTP/2 403\r\n\r\n{\"error\":{\"details\":[{\"reason\":\"SERVICE_DISABLED\"}]}}\n403"), Some(GoogleAuthIssue::ApiDisabled));
        assert_eq!(
            google_http_issue(403, b"HTTP/2 403\r\n\r\nsome private value\n403"),
            None
        );
        assert_eq!(
            GoogleAuthIssue::from_response(
                403,
                br#"{"error":{"details":[{"reason":"SERVICE_DISABLED"}]}}"#
            ),
            Some(GoogleAuthIssue::ApiDisabled)
        );
        assert_eq!(
            GoogleAuthIssue::from_response(403, br#"{"error":{"message":"SERVICE_DISABLED"}}"#),
            None
        );
    }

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
                                  cb, "nonce").unwrap().unwrap().value, "one+two");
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
    fn token_service_outage_is_not_lost_consent() {
        for status in [408,429,500,502,503,504] {
            let error = TokenUnavailable::response(status, Some(75)).unwrap_err();
            assert!(!persist::needs_reauthorization(&error));
            assert_eq!(error.get_ref().unwrap().downcast_ref::<TokenUnavailable>().unwrap().retry_after, Some(75));
        }
    }
    #[test]
    fn route_change_discards_partial_bytes_and_reports_connection_loss() {
        for exit in [16, 35, 92, 95, 96, 97] {
            for data in [b"\n000".as_slice(), b"HTTP/2 206\r\n\r\npartial\n206"] {
                let err = parse_transfer(data, 64, false, Some(exit)).err().unwrap();
                assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted, "curl {exit}");
            }
        }
        for exit in [60, 77, 90] {
            let err = parse_transfer(b"\n000", 64, false, Some(exit)).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn errors_are_not_success_and_binary_body_is_bounded() {
        let busy = parse_transfer(
            b"HTTP/2 429\r\nRetry-After: 5\r\n\r\nslow down\n429",
            128,
            true,
            Some(0),
        )
        .unwrap();
        assert_eq!(busy.retry_after, Some(5));
        assert!(busy.body.is_empty());
        let good=b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 103\r\n\r\nHTTP/2 206\r\nContent-Range: bytes 4-5/7\r\n\r\n\x00\xff\n206";
        let (reply, extent) = parse_transfer_with_range(good, 2, true, Some(0)).unwrap();
        assert_eq!(extent.as_deref(), Some("bytes 4-5/7"));
        assert_eq!(reply.body, [0, 255]);
        assert!(parse_transfer(good, 1, true, Some(0)).is_err());
        for code in [401, 403, 404, 429] {
            assert_eq!(
                parse_transfer(format!("\n{code}").as_bytes(), 0, false, Some(22))
                    .unwrap()
                    .status,
                code
            );
        }

        assert!(parse_transfer(b"HTTP/2 200\r\n\r\n1234\n200", 3, true, Some(0)).is_err());
        assert_eq!(
            parse_transfer(b"\n404", 0, false, Some(22)).unwrap().status,
            404
        );
        assert_eq!(parse_transfer(b"\n000", 0, false, Some(7)).err().unwrap().kind(),
            io::ErrorKind::ConnectionAborted);
        assert_eq!(parse_transfer(b"\n000", 0, false, Some(28)).err().unwrap().kind(),
            io::ErrorKind::TimedOut);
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
    fn callback_read_tolerates_fragmented_request_and_keeps_state_bound() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let cb = format!("http://{addr}/");
        let browser = std::thread::spawn(move || {
            let mut socket = TcpStream::connect(addr).unwrap();
            socket
                .write_all(b"GET /?state=nonce&code=abc HTTP/1.1\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(35));
            write!(socket, "Host: {addr}\r\n\r\n").unwrap();
        });
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(false).unwrap();
        assert_eq!(
            callback_code(&mut stream, &cb, "nonce")
                .unwrap()
                .unwrap()
                .unwrap()
                .value,
            "abc"
        );
        browser.join().unwrap();
    }

    #[test]
    fn graph_read_retries_only_within_server_delay_budget() {
        let mut calls = 0;
        let mut slept = Vec::new();
        let res = retry_graph_get_with(
            || {
                calls += 1;
                Ok(Response {
                    status: if calls == 1 { 429 } else { 200 },
                    body: vec![],
                    location: None,
                    upload_range: None,
                    retry_after: Some(0),
                })
            },
            |d| slept.push(d),
            || 0.0,
        )
        .unwrap();
        assert_eq!((calls, res.status), (2, 200));
        assert!(slept.iter().all(|d| d.is_zero()));
        assert_eq!(
            http_retry_after(b"HTTP/2 503\r\nRetry-After: 12\r\n\r\n", 503),
            Some(12)
        );
        let res = retry_graph_get_with(
            || {
                Ok(Response {
                    status: 503,
                    body: vec![],
                    location: None,
                    upload_range: None,
                    retry_after: Some(90),
                })
            },
            |_| panic!("long Retry-After must not sleep at transport layer"),
            || 0.0,
        )
        .unwrap();
        assert_eq!(res.status, 503);
    }

    #[test]
    fn retry_after_is_a_floor_and_http_date_rounds_up() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(
            parse_retry_after_value("Mon, 12 Jan 1970 13:46:55 GMT", now),
            Some(15)
        );
        // 14.5s remaining must round up to 15s.
        let half = now + Duration::from_millis(500);
        assert_eq!(
            parse_retry_after_value("Mon, 12 Jan 1970 13:46:55 GMT", half),
            Some(15)
        );
        assert_eq!(parse_retry_after_value("not-a-delay", now), None);
        // Past HTTP-date is unusable → sentinel MAX (callers fall back).
        assert_eq!(
            http_retry_after(
                b"HTTP/2 429\r\nRetry-After: Mon, 12 Jan 1970 13:46:55 GMT\r\n\r\n",
                429
            ),
            Some(u64::MAX)
        );
        assert!(graph_client_backoff(4, 0.0).is_zero());
        assert_eq!(graph_client_backoff(4, 1.0), Duration::from_secs(4));
        assert_eq!(graph_client_backoff(90, 1.0), Duration::from_secs(6));
        assert_ne!(graph_client_backoff(6, 0.25), graph_client_backoff(6, 0.75));

        // Explicit Retry-After is never shortened by jitter.
        let mut slept = Vec::new();
        let mut calls = 0;
        let res = retry_graph_get_with(
            || {
                calls += 1;
                Ok(Response {
                    status: if calls == 1 { 429 } else { 200 },
                    body: vec![],
                    location: None,
                    upload_range: None,
                    retry_after: Some(4),
                })
            },
            |d| slept.push(d),
            || 0.0,
        )
        .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(slept, vec![Duration::from_secs(4)]);

        // Transport budget stays at three attempts for non-archive Graph reads.
        let mut calls = 0;
        let mut sleeps = 0u32;
        let res = retry_graph_get_with(
            || {
                calls += 1;
                Ok(Response {
                    status: 429,
                    body: vec![],
                    location: None,
                    upload_range: None,
                    retry_after: Some(1),
                })
            },
            |_| sleeps += 1,
            || 1.0,
        )
        .unwrap();
        assert_eq!((calls, sleeps, res.status), (3, 2, 429));
    }

    #[test]
    fn curl_config_escapes_without_allowing_new_options() {
        let mut cfg = Vec::new();
        assert!(config_line(&mut cfg, "header", "hi\nverbose").is_err());
        config_line(&mut cfg, "header", "quoted\\\"").unwrap();
        assert_eq!(cfg, b"header = \"quoted\\\\\\\"\"\n");
    }
}
