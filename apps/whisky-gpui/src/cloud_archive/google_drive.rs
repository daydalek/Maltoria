//! Google desktop Picker for game archives. The registration is user-provided;
//! no appDataFolder token or session is shared. Drive grants drive.file; we only read.
mod callback_request;

use super::{ArchiveSource, Binding, Provider, RemoteObject};
use maltoria_saves::remote::cloud::{
    GoogleAuthIssue, persist::{self, Lease, Role, Ticket},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    ops::Range,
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
const MAX_PICKED: usize = super::MAX_PARTS;
const PICKER_TIMEOUT: Duration = Duration::from_secs(600);
const METADATA_CONCURRENCY: usize = 4;

fn bad(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}
#[derive(Debug)]
struct Changed;
impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("bound archive no longer matches")
    }
}
impl std::error::Error for Changed {}
pub(crate) fn binding_changed(error: &io::Error) -> bool {
    super::download_issue_phase(error) == Some(super::queue::Phase::SourceChanged)
        || error.kind() == io::ErrorKind::NotFound
        || error.get_ref().is_some_and(|cause| cause.is::<Changed>())
}
#[cfg(test)]
pub(crate) fn wrong_account(error: &io::Error) -> bool {
    GoogleAuthIssue::from_io(error) == Some(GoogleAuthIssue::WrongAccount)
}
fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, Changed)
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
fn exactly_archive_scope(s: &str) -> bool {
    s.split_ascii_whitespace().eq([SCOPE])
}

#[derive(Clone)]
pub(crate) struct GoogleArchivePicker {
    id: String,
    desktop_secret: String,
}

impl GoogleArchivePicker {
    pub(crate) fn desktop(id: String, desktop_secret: String) -> Self {
        Self { id, desktop_secret }
    }

    pub(crate) fn client_fingerprint(&self) -> String {
        persist::client_fingerprint(&self.id)
    }

    #[cfg(test)]
    pub(crate) fn start(self) -> io::Result<GoogleArchiveConsent> {
        self.start_selection(false)
    }

    pub(crate) fn start_selection(self, remember: bool) -> io::Result<GoogleArchiveConsent> {
        self.authorize(Intent::Select, remember)
    }

    pub(crate) fn start_sign_in(
        self,
        selection: Option<(&Binding, usize)>,
        remember: bool,
    ) -> io::Result<GoogleArchiveConsent> {
        let group = selection
            .map(|(binding, entry)| PinnedGroup::new(binding, entry))
            .transpose()?;
        self.authorize(Intent::SignIn(group), remember)
    }

    pub(crate) fn restore(
        self,
        binding: &Binding,
        entry: usize,
        permit_saved_login: bool,
    ) -> io::Result<Option<GoogleArchiveSource>> {
        let group = PinnedGroup::new(binding, entry)?;
        let ticket = Ticket::new(Role::GoogleArchives, &self.id, permit_saved_login)?;
        let Some((saved, lease)) = ticket.restore(Some(group.account()))? else {
            return Ok(None);
        };
        self.from_saved(&group, &saved, lease, Arc::new(Curl)).map(Some)
    }

    fn from_saved(
        self,
        group: &PinnedGroup,
        account: &str,
        lease: Lease,
        http: Arc<dyn Http>,
    ) -> io::Result<GoogleArchiveSource> {
        if account != group.account() {
            return Err(GoogleAuthIssue::WrongAccount.error());
        }
        let mut token = Token::expired();
        if let Some((access, expires)) = lease.cached_access()? {
            match account_id(http.as_ref(), &access, &|| lease.check()) {
                Ok(remote) if remote == account => {
                    token.access = access;
                    token.expires = expires;
                    token.bound = true;
                }
                Ok(_) => return Err(GoogleAuthIssue::WrongAccount.error()),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
                Err(e) => return Err(e),
            }
        }
        lease.check()?;
        let source = GoogleArchiveSource {
            registration: self,
            account: account.into(),
            lease,
            token: Mutex::new(token),
            chosen: group.items().collect(),
            http,
        };
        source.check_group(group)?;
        Ok(source)
    }

    fn authorize(self, intent: Intent, remember: bool) -> io::Result<GoogleArchiveConsent> {
        let ticket = Ticket::new(Role::GoogleArchives, &self.id, remember)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let callback = Url::parse(&format!(
            "http://127.0.0.1:{}/",
            listener.local_addr()?.port()
        ))
        .map_err(|_| bad("could not create Google Picker callback"))?;
        let state = ephemeral();
        let verifier = ephemeral();
        let client_fp = self.client_fingerprint();
        // Only force Google's full consent screen on explicit sign-in / first
        // grant, or when a persistent refresh token is requested and not yet held.
        let needs_consent = match &intent {
            Intent::SignIn(_) => true,
            Intent::Select => !persist::status(Role::GoogleArchives)
                .ok()
                .flatten()
                .is_some_and(|info| info.client == client_fp && (!remember || info.remembered)),
        };
        let mut url = Url::parse(AUTHORIZE).unwrap();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("client_id", &self.id)
                .append_pair("redirect_uri", callback.as_str())
                .append_pair("response_type", "code")
                .append_pair("scope", SCOPE)
                .append_pair("include_granted_scopes", "false")
                .append_pair("access_type", if remember { "offline" } else { "online" })
                .append_pair("state", &state)
                .append_pair(
                    "code_challenge",
                    &base64_url(&Sha256::digest(verifier.as_bytes())),
                )
                .append_pair("code_challenge_method", "S256");
            if needs_consent {
                query.append_pair("prompt", "consent");
            }
            if matches!(&intent, Intent::Select) {
                query
                    .append_pair("trigger_onepick", "true")
                    .append_pair("allow_multiple", "true");
            }
        }
        let strings = crate::i18n::s();
        Ok(GoogleArchiveConsent {
            intent,
            ticket,
            remember,
            listener,
            callback,
            state,
            verifier,
            url,
            registration: self,
            accepted_message: strings.cloud_archive.auth_received,
            rejected_message: strings.google_setup.authorization_failed,
        })
    }
}

enum Intent {
    Select,
    SignIn(Option<PinnedGroup>),
}

// Authorization may inspect only the files needed by the selected group.
// Keep the original full Binding, ordinal and cache id with the caller/job;
// constructing this view never creates or rewrites a persisted Binding.
struct PinnedGroup(Vec<RemoteObject>);

impl PinnedGroup {
    fn new(binding: &Binding, entry: usize) -> io::Result<Self> {
        binding.verify()?;
        if binding.provider() != Provider::GoogleDrive
            || binding.objects().iter().any(|object| {
                !identifier(&object.account) || !file_id(&object.item)
            })
        {
            return Err(denied("not a valid Google archive binding"));
        }
        // selected_objects validates the original group (including any
        // provider-attested common-parent proof) before any network request.
        Ok(Self(binding.selected_objects(Some(entry))?))
    }

    fn account(&self) -> &str {
        &self.0[0].account
    }

    fn items(&self) -> impl Iterator<Item = String> + '_ {
        self.0.iter().map(|object| object.item.clone())
    }

    fn matches(&self, current: &[RemoteObject]) -> bool {
        self.0.len() == current.len()
            && self.0.iter().zip(current).all(|(pinned, object)| {
                pinned.name == object.name && super::same_version(pinned, object)
            })
    }
}

pub(crate) struct GoogleArchiveConsent {
    intent: Intent,
    ticket: Ticket,
    remember: bool,
    listener: TcpListener,
    callback: Url,
    state: String,
    verifier: String,
    url: Url,
    registration: GoogleArchivePicker,
    accepted_message: &'static str,
    rejected_message: &'static str,
}

struct Pick {
    scope_attested: bool,
    code: String,
    ids: Vec<String>,
}

impl GoogleArchiveConsent {
    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    pub(crate) fn with_callback_messages(
        mut self,
        accepted: &'static str,
        rejected: &'static str,
    ) -> Self {
        self.accepted_message = accepted;
        self.rejected_message = rejected;
        self
    }

    pub(crate) fn finish(
        self,
        cancel: &AtomicBool,
    ) -> io::Result<(GoogleArchiveSource, Vec<RemoteObject>)> {
        self.finish_with_selection(cancel, |_| {})
    }

    /// Reports validated picker IDs, not authorization or download success.
    pub(crate) fn finish_with_selection(
        self,
        cancel: &AtomicBool,
        on_selected: impl FnOnce(usize),
    ) -> io::Result<(GoogleArchiveSource, Vec<RemoteObject>)> {
        self.finish_with(cancel, Arc::new(Curl), on_selected)
    }

    fn finish_with(
        self,
        cancel: &AtomicBool,
        http: Arc<dyn Http>,
        on_selected: impl FnOnce(usize),
    ) -> io::Result<(GoogleArchiveSource, Vec<RemoteObject>)> {
        let until = Instant::now() + PICKER_TIMEOUT;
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
            let selection = match read_callback(
                &mut stream, &self.callback, &self.state, matches!(&self.intent, Intent::Select),
            ) {
                Ok(Some(selection)) if !stopped() => selection,
                Ok(_) => {
                    reply(&mut stream, false, self.rejected_message);
                    continue;
                }
                Err(e) => {
                    reply(&mut stream, false, self.rejected_message);
                    return Err(e);
                }
            };
            reply(&mut stream, true, self.accepted_message);
            drop(stream);
            if stopped() {
                break;
            }
            let before_attempt = || {
                if stopped() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                self.ticket.check()
            };
            if matches!(&self.intent, Intent::Select) {
                before_attempt()?;
                on_selected(selection.ids.len());
            }
            let mut token = exchange(
                http.as_ref(),
                &self.registration,
                !selection.scope_attested,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", &selection.code),
                    ("code_verifier", &self.verifier),
                    ("redirect_uri", self.callback.as_str()),
                ],
                &before_attempt,
            )?;
            let account = super::download_retry::retry_source_op_default(cancel, || {
                account_id(http.as_ref(), &token.access, &before_attempt)
            })?;
            if let Intent::SignIn(Some(group)) = &self.intent
                && group.account() != account
            {
                return Err(GoogleAuthIssue::WrongAccount.error());
            }
            before_attempt()?;
            let ids = match &self.intent {
                Intent::Select => selection.ids,
                Intent::SignIn(None) => Vec::new(),
                Intent::SignIn(Some(group)) => group.items().collect(),
            };
            if !self.remember {
                token.refresh = None;
            }
            let lease = self.ticket.bind(&account, token.refresh.as_deref())?;
            lease.cache_access(&token.access, token.expires)?;
            token.bound = true;
            let source = GoogleArchiveSource {
                registration: self.registration,
                token: Mutex::new(token),
                account,
                chosen: ids.iter().cloned().collect(),
                lease,
                http,
            };
            let objects = selected_metadata(&ids, cancel, |id| {
                super::download_retry::retry_source_op_default(cancel, || source.metadata(id))
            })?;
            source.lease.check()?;
            if let Intent::SignIn(Some(group)) = self.intent && !group.matches(&objects) {
                return Err(changed());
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

// Join in input order to preserve both preview order and the first validation
// error on resume, even when a later part finishes first.
fn selected_metadata<I: Sync, T: Send>(
    items: &[I],
    cancel: &AtomicBool,
    lookup: impl Fn(&I) -> io::Result<T> + Sync,
) -> io::Result<Vec<T>> {
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    };
    let fetch = |item: &I| {
        check()?;
        lookup(item)
    };
    let mut objects = Vec::with_capacity(items.len());
    for batch in items.chunks(METADATA_CONCURRENCY) {
        if let [item] = batch {
            objects.push(fetch(item)?);
            continue;
        }
        check()?;
        std::thread::scope(|scope| -> io::Result<()> {
            let mut workers = Vec::new();
            for item in &batch[1..] {
                workers.push(std::thread::Builder::new().spawn_scoped(scope, || fetch(item))?);
            }
            objects.push(fetch(&batch[0])?);
            for worker in workers {
                objects.push(worker.join().map_err(|_| io::Error::other("Drive metadata worker failed"))??);
            }
            Ok(())
        })?;
    }
    check()?;
    Ok(objects)
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn callback_html(accepted: bool, message: &str) -> String {
    let (badge, accent) = if accepted {
        ("&#10003;", "#2e7d32")
    } else {
        ("&#10005;", "#c62828")
    };
    let body_text = html_escape(message);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Maltoria</title>\
         <style>\
         :root{{color-scheme:light dark;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;}}\
         body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#f5f6f8;color:#1b1e23;padding:24px;box-sizing:border-box;}}\
         @media(prefers-color-scheme:dark){{body{{background:#14161a;color:#eceff4;}}.card{{background:#1d2026;border-color:#2e3440;}}}}\
         .card{{max-width:420px;width:100%;background:#fff;border:1px solid #e2e6ec;border-radius:14px;padding:28px 24px;text-align:center;box-shadow:0 8px 24px rgba(0,0,0,.08);}}\
         .mark{{width:44px;height:44px;border-radius:50%;margin:0 auto 14px;display:grid;place-items:center;font-size:22px;color:#fff;background:{accent};}}\
         h1{{margin:0 0 10px;font-size:18px;font-weight:600;}}\
         p{{margin:0;font-size:14px;line-height:1.5;opacity:.85;}}\
         </style></head><body><main class=\"card\"><div class=\"mark\">{badge}</div>\
         <h1>Maltoria</h1><p>{body_text}</p></main></body></html>"
    )
}

fn reply(stream: &mut TcpStream, accepted: bool, message: &str) {
    let line = if accepted {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    let html = callback_html(accepted, message);
    let _ = write!(
        stream,
        "HTTP/1.1 {line}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\
         Content-Length: {}\r\n\r\n{html}",
        html.len()
    );
}

fn read_callback(
    stream: &mut TcpStream, callback: &Url, state: &str, select: bool,
) -> io::Result<Option<Pick>> {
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
    let Some(target) = std::str::from_utf8(&data[..end])
        .ok()
        .and_then(|head| callback_request::target(head, callback.authority()))
    else {
        return Ok(None);
    };
    parse_callback_for(target, callback, state, select)
}

#[cfg(test)]
fn parse_callback(target: &str, callback: &Url, state: &str) -> io::Result<Option<Pick>> {
    parse_callback_for(target, callback, state, true)
}

fn parse_callback_for(
    target: &str, callback: &Url, state: &str, select: bool,
) -> io::Result<Option<Pick>> {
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
        if let Some(issue) = single("error").and_then(|code| GoogleAuthIssue::from_code(&code)) {
            return Err(issue.error());
        }
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Google Picker access was not granted",
        ));
    }
    let scope = single("scope");
    let scope_attested = scope.as_deref().is_some_and(exactly_archive_scope);
    if !scope_attested && (select || url.query_pairs().any(|(k, _)| k == "scope")) {
        return Err(persist::reauthorize());
    }
    let code = single("code")
        .filter(|value| token_text(value))
        .ok_or_else(|| bad("Google Picker returned no valid authorization code"))?;
    if !select {
        if url.query_pairs().any(|(k, _)| k == "picked_file_ids") {
            return Err(bad("unexpected selections during account sign-in"));
        }
        return Ok(Some(Pick { scope_attested, code, ids: Vec::new() }));
    }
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
    Ok(Some(Pick { scope_attested, code, ids }))
}

fn ephemeral() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(super) fn base64_url(data: &[u8]) -> String {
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

impl Token {
    fn expired() -> Self {
        Self { bound: false, access: String::new(), refresh: None, expires: Instant::now() }
    }
}

fn exchange(
    http: &dyn Http,
    reg: &GoogleArchivePicker,
    require_scope: bool,
    args: &[(&str, &str)],
    before_attempt: &dyn Fn() -> io::Result<()>,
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
    let response = http.request_checked(
        "POST", &Url::parse(TOKEN).unwrap(), None, None, Some(&form.finish()),
        METADATA_LIMIT, before_attempt,
    )?;
    check_google_json_status(&response)?;
    let reply: Reply = serde_json::from_slice(&response.body)
        .map_err(|_| bad("invalid Google Picker authorization response"))?;
    // OAuth token responses may omit scope when unchanged. The initial code
    // was bound to this exact scope by the Picker callback above; refreshes
    // also send this exact scope. Reject any explicit broader grant.
    if (require_scope && reply.scope.is_none())
        || reply.scope.as_deref().is_some_and(|scope| !exactly_archive_scope(scope))
    {
        return Err(persist::reauthorize());
    }
    if !reply.token_type.eq_ignore_ascii_case("bearer")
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

fn check_google_json_status(response: &HttpReply) -> io::Result<()> {
    if matches!(response.status, 408 | 429 | 500..=599)
        && let Some(e) = super::provider_http_error(response.status, None)
    {
        return Err(e);
    }
    if response.status != 200 {
        return Err(
            GoogleAuthIssue::from_response(response.status, &response.body)
                .map(GoogleAuthIssue::error)
                .unwrap_or_else(|| http_error(response.status)),
        );
    }
    Ok(())
}

fn drive_url(path: &str) -> Url {
    Url::parse(DRIVE).unwrap().join(path).unwrap()
}
fn account_id(
    http: &dyn Http, token: &str, before_attempt: &dyn Fn() -> io::Result<()>,
) -> io::Result<String> {
    let mut url = drive_url("/drive/v3/about");
    url.query_pairs_mut()
        .append_pair("fields", "user(permissionId)");
    let response = http.request_checked("GET", &url, Some(token), None, None, METADATA_LIMIT, before_attempt)?;
    check_google_json_status(&response)?;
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
    lease: Lease,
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
    parents: Option<Vec<String>>,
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
    pub(crate) fn client_fingerprint(&self) -> String { self.registration.client_fingerprint() }
    pub(crate) fn remembered(&self) -> bool { self.lease.remembered() }

    fn check_group(&self, group: &PinnedGroup) -> io::Result<()> {
        // A cold restore may still need a grant refresh and account check.
        // Resolve it once so competing workers cannot retry a failed refresh.
        if group.0.len() > 1 {
            self.access(None)?;
        }
        let cancel = AtomicBool::new(false);
        selected_metadata(&group.0, &cancel, |pinned| {
            super::download_retry::retry_source_op_default(&cancel, || {
                let current = self.refresh(pinned)?;
                if pinned.name != current.name || !super::same_version(pinned, &current) {
                    return Err(changed());
                }
                Ok(())
            })
        })?;
        self.lease.check()
    }

    fn access(&self, rejected: Option<&str>) -> io::Result<String> {
        let check = || self.lease.check();
        check()?;
        let mut token = self.token.lock().map_err(|_| bad("Google archive token state unavailable"))?;
        if !token.bound || Instant::now() >= token.expires || rejected == Some(token.access.as_str()) {
            token.bound = false;
            let mut wrong_account = false;
            let refreshed = self.lease.refresh(token.refresh.as_deref(), |prior| {
                if let Some((cached, expires)) = self.lease.cached_access()?
                    && rejected != Some(cached.as_str())
                    && Instant::now() < expires
                {
                    return Ok((
                        persist::Candidate {
                            access: cached,
                            expires,
                            refresh: prior.to_owned(),
                        },
                        None,
                    ));
                }
                let candidate = match self.lease.take_candidate(prior)? {
                    Some(candidate) if Instant::now() < candidate.expires => candidate,
                    expired => {
                        let input = expired.as_ref().map_or(prior, |value| value.refresh.as_str());
                        let result = exchange(
                            self.http.as_ref(), &self.registration, false,
                            &[("grant_type", "refresh_token"), ("refresh_token", input), ("scope", SCOPE)],
                            &check,
                        );
                        let value = match result {
                            Ok(value) => value,
                            Err(error) => {
                                if !persist::needs_reauthorization(&error) && let Some(c) = expired {
                                    self.lease.park_candidate(prior, c)?;
                                }
                                return Err(error);
                            }
                        };
                        persist::Candidate {
                            access: value.access, expires: value.expires,
                            refresh: value.refresh.unwrap_or_else(|| input.to_owned()),
                        }
                    }
                };
                match account_id(self.http.as_ref(), &candidate.access, &check) {
                    Ok(account) if account == self.account => {}
                    Ok(_) => {
                        wrong_account = true;
                        return Err(persist::reauthorize());
                    }
                    Err(error) => {
                        if !persist::needs_reauthorization(&error) {
                            let mut candidate = candidate;
                            if error.kind()==io::ErrorKind::PermissionDenied {
                                candidate.expires = Instant::now();
                            }
                            self.lease.park_candidate(prior, candidate)?;
                        }
                        return Err(error);
                    }
                }
                let rotated = (candidate.refresh != prior).then(|| candidate.refresh.clone());
                self.lease.cache_access(&candidate.access, candidate.expires)?;
                Ok((candidate, rotated))
            });
            if wrong_account {
                // The lease handled invalidation. Keep a confirmed mismatch
                // distinct from missing/expired consent at the UI boundary.
                return Err(GoogleAuthIssue::WrongAccount.error());
            }
            let next = refreshed?;
            self.lease.cache_access(&next.access, next.expires)?;
            *token = Token {
                bound: true, access: next.access, refresh: Some(next.refresh), expires: next.expires,
            };
        }
        check()?;
        Ok(token.access.clone())
    }

    fn get(&self, url: &Url, range: Option<&str>, cap: usize) -> io::Result<HttpReply> {
        let check = || self.lease.check();
        let access = self.access(None)?;
        let mut reply = self.http.request_checked("GET", url, Some(&access), range, None, cap, &check)?;
        if reply.status == 401 {
            let refreshed = self.access(Some(&access))?;
            reply = self.http.request_checked("GET", url, Some(&refreshed), range, None, cap, &check)?;
        }
        check()?;
        Ok(reply)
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
            "id,name,mimeType,driveId,parents,headRevisionId,size,sha256Checksum,trashed,capabilities(canDownload)");
        let response = self.get(&url, None, METADATA_LIMIT)?;
        if response.status != 200 {
            return Err(http_error(response.status));
        }
        let data: Metadata = serde_json::from_slice(&response.body)
            .map_err(|_| bad("invalid Google archive metadata"))?;
        if data.trashed { return Err(changed()); }
        if data.id != item
            || !data.capabilities.can_download
            || data.mime_type.is_empty()
            || data.mime_type.starts_with("application/vnd.google-apps.")
            || !super::opaque(&data.name)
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
            .filter(|v| super::digest(v))
            .ok_or_else(|| bad("selected Google file does not expose a SHA-256 content digest"))?;
        let length = data
            .size
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .ok_or_else(|| bad("invalid Google archive length"))?;
        // No lookup of the folder or its children. These fields describe the
        // selected Drive file authorized by the existing drive.file grant.
        let parent_key=match data.parents.as_deref().unwrap_or_default(){
            [parent] if file_id(parent)=>Some(format!("{:x}",Sha256::digest([
                b"maltoria-google-archive-parent-v1:".as_slice(),self.account.as_bytes(),
                &[0],drive.as_bytes(),&[0],parent.as_bytes(),
            ].concat()))),
            _=>None,
        };
        Ok(RemoteObject {
            provider: Provider::GoogleDrive,
            account: self.account.clone(),
            drive,
            item: data.id,
            revision,
            name: data.name,
            length,
            sha256: Some(sha256),
            quick_xor: None,
            parent_key,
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
        let cap = super::checked_range_len(&range, object.length).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid Google archive range")
        })?;
        // download() pins current metadata before and after the stream and
        // requires the selected SHA-256 over all bytes including resumed prefixes.
        if object.provider != Provider::GoogleDrive
            || object.account != self.account
            || object.sha256.is_none()
        {
            return Err(denied("invalid Google archive binding"));
        }
        let mut url = self.item_url(&object.item)?;
        url.query_pairs_mut().append_pair("alt", "media");
        let requested = format!("bytes={}-{}", range.start, range.end - 1);
        let response = self.get(&url, Some(&requested), cap)?;
        if !matches!(response.status, 200 | 206) {
            return Err(http_error(response.status));
        }
        super::validate_range_response(
            response.status,
            response.content_range.as_deref(),
            response.body.len(),
            &range,
            object.length,
            true,
        )?;
        // files.get downloads the current blob. A write could race the metadata
        // check at the start; the manifest's full SHA-256 MUST be verified over the
        // assembled file before any extraction or installation.
        Ok(response.body)
    }
}

fn http_error(status: u16) -> io::Error {
    if let Some(error) = super::provider_http_error(status, None) { return error; }
    match status {
        401 | 403 => denied("Google Drive archive access denied"),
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

    #[allow(clippy::too_many_arguments)]
    fn request_checked(
        &self, method: &str, url: &Url, token: Option<&str>, range: Option<&str>,
        form: Option<&str>, cap: usize, before_attempt: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<HttpReply> {
        before_attempt()?;
        self.request(method, url, token, range, form, cap)
    }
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
        self.request_checked(method, url, token, range, form, cap, &|| Ok(()))
    }

    fn request_checked(
        &self, method: &str, url: &Url, token: Option<&str>, range: Option<&str>,
        form: Option<&str>, cap: usize, before_attempt: &dyn Fn() -> io::Result<()>,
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
        let reply =
            maltoria_saves::remote::cloud::google_archive_request(url, token, range, form, cap, before_attempt)?;
        if (method == "GET" || matches!(reply.status, 408 | 429 | 500..=599))
            && let Some(error) = super::provider_http_error(reply.status, reply.retry_after) {
            return Err(error);
        }
        Ok(HttpReply {
            status: reply.status,
            body: reply.body,
            content_range: reply.content_range,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BODY: &[u8] = b"binary archive fixture";
    static TEST_CONNECTION: Mutex<()> = Mutex::new(());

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
        ReplacePatchOnly,
        WrongAccount,
        SplitSameFolder,
        SplitDifferentFolders,
        SplitNoParent,
        OrdinaryHasParent,
        TransientMetadata,
    }
    struct Fixture {
        mode: Mutex<Mode>,
        metadata_reads: std::sync::atomic::AtomicUsize,
    }
    impl Fixture {
        fn new() -> Self {
            Self {
                mode: Mutex::new(Mode::Normal),
                metadata_reads: Default::default(),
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
                    let account = if mode == Mode::WrongAccount { "another-account" } else { "test-account" };
                    serde_json::to_vec(&json!({"user":{"permissionId":account}}))?
                }
                ("GET", p) if p.starts_with("/drive/v3/files/") => {
                    assert_eq!(token, Some("synthetic-access"));
                    let id = p.strip_prefix("/drive/v3/files/").unwrap();
                    assert!(matches!(id, "part-02" | "part-01"));
                    if range.is_none() {
                        let reads = self.metadata_reads.fetch_add(1, Ordering::Relaxed) + 1;
                        if mode == Mode::TransientMetadata && reads == 1 {
                            return Ok(HttpReply {
                                status: 503,
                                content_range: None,
                                body: Vec::new(),
                            });
                        }
                    }
                    match range {
                        None => {
                            assert!(url.query_pairs().any(|(k,v)|k=="fields" && v.split(',').any(|f|f=="parents")));
                            let split=matches!(mode,Mode::SplitSameFolder|Mode::SplitDifferentFolders|Mode::SplitNoParent);
                            let name=if split {format!("Game.7z.0{}",id.trim_start_matches("part-"))}else{format!("Game-{id}.zip")};
                            let parents=match mode {
                                Mode::SplitSameFolder|Mode::OrdinaryHasParent=>vec!["folder-one"],
                                Mode::SplitDifferentFolders if id=="part-01"=>vec!["folder-one"],
                                Mode::SplitDifferentFolders=>vec!["folder-two"],
                                _=>vec![],
                            };
                            serde_json::to_vec(&json!({
                            "id":id, "name":name, "mimeType":"application/zip", "parents":parents,
                            "headRevisionId":if mode == Mode::ReplaceObject
                                || mode == Mode::ReplacePatchOnly && id == "part-02" {
                                "rev-new"
                            } else {
                                "rev-pinned"
                            },
                            "size":BODY.len().to_string(), "sha256Checksum":format!("{:x}", Sha256::digest(BODY)),
                            "trashed":false, "capabilities":{"canDownload":true},
                        }))?
                        }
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
            write!(s, "GET /?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
            let mut answer = String::new();
            s.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(answer.contains("Content-Type: text/html; charset=utf-8\r\n"));
            assert!(answer.contains("Maltoria"));
        });
        let mut selected = None;
        let result = pending.finish_with(&AtomicBool::new(false), http.clone(), |count| {
            assert_eq!(http.metadata_reads.load(Ordering::Relaxed), 0);
            selected = Some(count);
        }).unwrap();
        browser.join().unwrap();
        assert_eq!(selected, Some(2));
        result
    }

    #[test]
    fn metadata_overlaps_but_preserves_picker_order() {
        let ids = ["first".to_owned(), "second".to_owned()];
        let ready = std::sync::Condvar::new();
        let second = Mutex::new(false);
        let objects = selected_metadata(&ids, &AtomicBool::new(false), |id| {
            if id == "first" {
                let (done, _) = ready.wait_timeout_while(
                    second.lock().unwrap(), Duration::from_secs(5), |done| !*done,
                ).unwrap();
                assert!(*done, "second lookup did not overlap the first");
            } else {
                *second.lock().unwrap() = true;
                ready.notify_one();
            }
            Ok(id.to_owned())
        }).unwrap();
        assert_eq!(objects, ids);
    }

    #[test]
    fn metadata_keeps_single_file_inline_and_first_error_in_group_order() {
        let cancel = AtomicBool::new(false);
        let caller = std::thread::current().id();
        let single = selected_metadata(&[1], &cancel, |_| Ok(std::thread::current().id())).unwrap();
        assert_eq!(single, [caller]);

        let error = selected_metadata(&[0, 1, 2], &cancel, |part| match part {
            0 => Ok(()),
            1 => Err(changed()),
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        }).unwrap_err();
        assert!(binding_changed(&error));
    }

    #[test]
    fn cancelled_or_invalid_metadata_never_returns_a_partial_selection() {
        let ids: Vec<_> = (0..MAX_PICKED).map(|i| i.to_string()).collect();
        let cancel = AtomicBool::new(false);
        let error = selected_metadata(&ids, &cancel, |id| {
            assert!(id.parse::<usize>().unwrap() < METADATA_CONCURRENCY);
            if id == "1" {
                return Err(changed());
            }
            Ok(())
        }).unwrap_err();
        assert!(binding_changed(&error));

        let error = selected_metadata(&ids, &cancel, |id| {
            assert!(id.parse::<usize>().unwrap() < METADATA_CONCURRENCY);
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn byoc_game_archives_never_mutate_drive_files() {
        let url = drive_url("/drive/v3/files/test-id");
        for method in ["DELETE", "PATCH", "PUT", "POST"] {
            assert!(
                Curl.request(method, &url, Some("fixture"), None, None, 64)
                    .is_err()
            );
        }
        let url = Url::parse("https://oauth2.googleapis.com/revoke").unwrap();
        assert!(
            Curl.request("POST", &url, None, None, Some("x"), 64)
                .is_err()
        );
    }
    #[test]
    fn picker_metadata_retries_a_transient_provider_failure() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        let fake = Arc::new(Fixture::new());
        *fake.mode.lock().unwrap() = Mode::TransientMetadata;
        let (_, selected) = complete_picker(fake.clone());
        assert_eq!(selected.len(), 2);
        assert!(
            fake.metadata_reads.load(Ordering::Relaxed) >= 3,
            "post-picker metadata must retry the transient failure"
        );
    }

    #[test]
    fn actual_picker_ingress_keeps_multiple_selected_ids_and_checks_ranges() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        let fake = Arc::new(Fixture::new());
        let (source, selected) = complete_picker(fake.clone());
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

        assert_eq!(fake.metadata_reads.load(Ordering::Relaxed), 2);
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
    fn selected_google_split_volumes_handle_same_different_and_shared_unparented_folders() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        for mode in [Mode::SplitSameFolder,Mode::SplitDifferentFolders,Mode::SplitNoParent] {
            let fake=Arc::new(Fixture::new());
            *fake.mode.lock().unwrap()=mode;
            let (source,objects)=complete_picker(fake.clone());
            // Fixtures reject any request outside the two explicit file IDs.
            assert_eq!(fake.metadata_reads.load(Ordering::Relaxed),2);
            let preview=super::super::BindingPreview::new(objects.clone());
            match mode {
                Mode::SplitSameFolder => {
                    let preview = preview.unwrap();
                    assert!(!preview.unverified_shared_parent);
                    let binding = preview.binding;
                    assert!(!binding.unverified_shared_parent());
                    let group = PinnedGroup::new(&binding, binding.group_entry(None).unwrap()).unwrap();
                    assert!(objects[0].parent_key.is_some() && objects[0].parent_key==objects[1].parent_key);
                    source.check_group(&group).unwrap();
                    assert_eq!(fake.metadata_reads.load(Ordering::Relaxed), 4);
                    *fake.mode.lock().unwrap()=Mode::SplitDifferentFolders;
                    assert!(binding_changed(&source.check_group(&group).unwrap_err()));
                    assert_eq!(fake.metadata_reads.load(Ordering::Relaxed), 6);
                }
                Mode::SplitDifferentFolders => {
                    assert!(super::super::is_incomplete_volumes(&preview.err().unwrap()));
                }
                Mode::SplitNoParent => {
                    // Shared-with-me multi-part archives lacking `parents` are flagged
                    // for explicit user confirmation rather than hard-rejected.
                    let preview = preview.unwrap();
                    assert!(preview.unverified_shared_parent);
                    assert!(preview.binding.unverified_shared_parent());
                    assert!(preview.binding.groups().unwrap()[0].unverified_shared_parent);
                    let entry = preview.binding.group_entry(None).unwrap();
                    let group = PinnedGroup::new(&preview.binding, entry).unwrap();
                    source.check_group(&group).unwrap();
                }
                _ => unreachable!(),
            }
        }
        let fake=Arc::new(Fixture::new());
        *fake.mode.lock().unwrap()=Mode::OrdinaryHasParent;
        let (source,mut objects)=complete_picker(fake);
        assert!(objects.iter().all(|object|object.parent_key.is_some()));
        let mut ordinary=super::super::BindingPreview::new(objects.clone()).unwrap().binding;
        assert!(ordinary.objects().iter().all(|file|file.parent_key.is_none()));
        for group in ordinary.groups().unwrap() {
            let pinned = PinnedGroup::new(&ordinary, group.entry).unwrap();
            assert!(source.check_group(&pinned).is_ok());
        }
        objects.truncate(1);
        objects[0].parent_key=None; // old binding format
        ordinary=Binding::new(objects).unwrap();
        let legacy = PinnedGroup::new(&ordinary, ordinary.group_entry(None).unwrap()).unwrap();
        source.check_group(&legacy).unwrap();
    }

    #[test]
    fn replacement_wrong_total_or_ignored_partial_gets_no_accepted_bytes() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        let fake = Arc::new(Fixture::new());
        let (source, selected) = complete_picker(fake.clone());
        *fake.mode.lock().unwrap() = Mode::ReplaceObject;
        let binding = super::super::Binding::new(selected.clone()).unwrap();
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(Uuid::new_v4().to_string());
        assert!(
            super::super::download(&tmp, &binding, &source, &AtomicBool::new(false), |_, _| {})
                .is_err()
        );
        std::fs::remove_dir_all(tmp).unwrap();
        for mode in [Mode::IgnoreRange, Mode::WrongTotal] {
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
        // Up to MAX_PARTS (128) distinct file IDs are accepted; 129 are rejected.
        let ok_128 = (0..super::super::MAX_PARTS)
            .map(|i| format!("file-{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            parse_callback(&query("test-state", SCOPE, &ok_128), &callback, "test-state")
                .unwrap()
                .unwrap()
                .ids
                .len(),
            super::super::MAX_PARTS
        );
        let too_many = (0..=super::super::MAX_PARTS)
            .map(|i| format!("file-{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_callback(&query("test-state", SCOPE, &too_many), &callback, "test-state").is_err());
    }

    #[test]
    fn rotated_grant_is_quarantined_until_identity_lookup_succeeds() {
        let _guard = TEST_CONNECTION.lock().unwrap();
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
        let lease = Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap().bind("account", Some("before")).unwrap();
        let source = GoogleArchiveSource {
            lease: lease.clone(),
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
        assert!(lease.cached_access().unwrap().is_none());
        drop(source);
        let (_, restored) = Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap().restore(Some("account")).unwrap().unwrap();
        let fresh = GoogleArchiveSource {
            lease: restored, registration: registration(), token: Mutex::new(Token::expired()),
            account: "account".into(), chosen: BTreeSet::new(), http: http.clone(),
        };
        assert_eq!(fresh.access(None).unwrap(), "next");
        assert_eq!(http.tokens.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn same_account_with_only_an_online_session_reopens_pinned_files() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        let provider = Arc::new(Fixture::new());
        let (source, objects) = complete_picker(provider.clone());
        assert!(!source.remembered());
        assert!(source.token.lock().unwrap().refresh.is_none());
        drop(source);
        let binding = Binding::new(objects).unwrap();
        let (account, lease) = Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap().restore(Some("test-account")).unwrap().unwrap();
        let group = PinnedGroup::new(&binding, 0).unwrap();
        let reopened = registration().from_saved(&group, &account, lease, provider).unwrap();
        assert!(reopened.item_url("unbound").is_err());
        assert_eq!(reopened.read_range(&binding.objects()[0], 0..6).unwrap(), &BODY[..6]);
    }

    #[test]
    fn restore_and_reauthorization_only_open_the_chosen_group() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        let provider = Arc::new(Fixture::new());
        let (_, objects) = complete_picker(provider.clone());
        let binding = Binding::new(objects).unwrap();
        let cache_id = binding.cache_id();
        let index = |item: &str| binding.objects().iter().position(|object| object.item == item).unwrap();
        let selected = index("part-01");
        let patch = index("part-02");
        let saved = || Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap().restore(Some("test-account")).unwrap().unwrap();

        *provider.mode.lock().unwrap() = Mode::ReplacePatchOnly;
        let baseline = provider.metadata_reads.load(Ordering::Relaxed);
        let (account, lease) = saved();
        let group = PinnedGroup::new(&binding, selected).unwrap();
        let resumed = registration().from_saved(&group, &account, lease, provider.clone()).unwrap();
        assert_eq!(provider.metadata_reads.load(Ordering::Relaxed), baseline + 1);
        assert_eq!(resumed.read_range(&binding.objects()[selected], 0..6).unwrap(), &BODY[..6]);
        assert!(resumed.refresh(&binding.objects()[patch]).is_err());
        assert_eq!(provider.metadata_reads.load(Ordering::Relaxed), baseline + 1);

        // Real loopback authorization-code callback; the token and every Drive
        // request are synthetic. Reauthorization must not reopen the Picker or
        // require the user to select the stale patch again.
        let consent = registration().start_sign_in(Some((&binding, selected)), false).unwrap();
        let params: std::collections::BTreeMap<_, _> = consent.url().query_pairs().collect();
        assert!(!params.contains_key("trigger_onepick"));
        assert_eq!(params["scope"], SCOPE);
        assert_eq!(params["prompt"], "consent");
        let mut callback = consent.callback.clone();
        callback.query_pairs_mut()
            .append_pair("state", &params["state"])
            .append_pair("scope", SCOPE)
            .append_pair("code", "synthetic/code");
        let port = callback.port().unwrap();
        let query = callback.query().unwrap().to_owned();
        let browser = std::thread::spawn(move || {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            write!(stream, "GET /?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(answer.contains("Content-Type: text/html; charset=utf-8\r\n"));
        });
        let (fresh, files) = consent.finish_with(&AtomicBool::new(false), provider.clone(), |_| {
            panic!("sign-in must not announce a picker selection")
        }).unwrap();
        browser.join().unwrap();
        assert_eq!(files.len(), 1);
        assert!(group.matches(&files));
        assert!(fresh.refresh(&binding.objects()[patch]).is_err());
        assert_eq!(provider.metadata_reads.load(Ordering::Relaxed), baseline + 2);
        assert_eq!(binding.cache_id(), cache_id);
        assert_eq!(binding.objects().len(), 2);

        // The same unchanged binding is rejected when the changed member is
        // the selected one, not when its unrelated neighbor is selected.
        let (account, lease) = saved();
        let changed_patch = PinnedGroup::new(&binding, patch).unwrap();
        let error = registration().from_saved(&changed_patch, &account, lease, provider.clone()).err().unwrap();
        assert!(binding_changed(&error));
        assert_eq!(provider.metadata_reads.load(Ordering::Relaxed), baseline + 3);

        // A confirmed account mismatch never probes even one pinned object or
        // turns into the otherwise recoverable missing-grant condition.
        *provider.mode.lock().unwrap() = Mode::WrongAccount;
        let (account, lease) = saved();
        let error = registration().from_saved(&group, &account, lease, provider.clone()).err().unwrap();
        assert!(wrong_account(&error));
        assert!(!persist::needs_reauthorization(&error));
        assert_eq!(provider.metadata_reads.load(Ordering::Relaxed), baseline + 3);
    }

    #[test]
    fn provider_reauthorization_invalidates_the_lease_before_any_archive_data() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        struct Revoked;
        impl Http for Revoked {
            fn request(&self, method: &str, url: &Url, _: Option<&str>,
                       _: Option<&str>, _: Option<&str>, _: usize) -> io::Result<HttpReply> {
                assert_eq!((method, url.as_str()), ("POST", TOKEN));
                Err(persist::reauthorize())
            }
        }
        let lease = Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap().bind("test-account", Some("synthetic-refresh")).unwrap();
        let source = GoogleArchiveSource {
            lease: lease.clone(), registration: registration(), token: Mutex::new(Token::expired()),
            account: "test-account".into(), chosen: BTreeSet::new(), http: Arc::new(Revoked),
        };
        assert!(persist::needs_reauthorization(&source.access(None).unwrap_err()));
        assert!(lease.check().is_err());
    }

    #[test]
    fn picker_and_plain_connection_obey_remember_and_exact_scope() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        for (remember, expected) in [(false, "online"), (true, "offline")] {
            let pick = registration().start_selection(remember).unwrap();
            let connect = registration().start_sign_in(None, remember).unwrap();
            for (auth, picks_files) in [(pick, true), (connect, false)] {
                let params: std::collections::BTreeMap<_, _> = auth.url().query_pairs().collect();
                assert_eq!(params["access_type"], expected);
                assert_eq!(params["scope"], SCOPE);
                assert_eq!(params.contains_key("trigger_onepick"), picks_files);
                assert_eq!(params.contains_key("allow_multiple"), picks_files);
            }
        }
    }

    #[test]
    fn picker_omits_prompt_consent_when_matching_session_exists_and_escapes_html_callback() {
        let _guard = TEST_CONNECTION.lock().unwrap();
        // When another client (no existing session) starts selection, prompt=consent IS requested.
        let fresh_client = GoogleArchivePicker {
            id: "brand-new-client".into(),
            desktop_secret: "secret".into(),
        };
        let fresh = fresh_client.start_selection(false).unwrap();
        let fresh_params: std::collections::BTreeMap<_, _> = fresh.url().query_pairs().collect();
        assert_eq!(fresh_params.get("prompt").map(|v| v.as_ref()), Some("consent"));

        // Bind a session for `registration()` and verify subsequent Picker re-binds omit prompt=consent
        // for online selection, while upgrading to remember=true still requests consent if not remembered.
        let _lease = Ticket::new(Role::GoogleArchives, "synthetic-client", false)
            .unwrap()
            .bind("test-account", None)
            .unwrap();
        let reuse = registration().start_selection(false).unwrap();
        let reuse_params: std::collections::BTreeMap<_, _> = reuse.url().query_pairs().collect();
        assert!(!reuse_params.contains_key("prompt"));
        let upgrade = registration().start_selection(true).unwrap();
        let upgrade_params: std::collections::BTreeMap<_, _> = upgrade.url().query_pairs().collect();
        assert_eq!(upgrade_params.get("prompt").map(|v| v.as_ref()), Some("consent"));

        let escaped = callback_html(true, "<script>alert('x')&\"y\"</script>");
        assert!(!escaped.contains("<script>"));
        assert!(escaped.contains("&lt;script&gt;alert(&#39;x&#39;)&amp;&quot;y&quot;&lt;/script&gt;"));
        assert_eq!(PICKER_TIMEOUT, Duration::from_secs(600));
        assert_eq!(MAX_PICKED, super::super::MAX_PARTS);
    }
}
