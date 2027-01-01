//! Shared blocking HTTPS transport with connection pooling.
use super::bad;
use std::{
    io::{self, Read},
    time::{Duration, Instant},
};
use ureq::{
    Agent, Proxy, SendBody,
    tls::{RootCerts, TlsConfig},
};
use url::Url;

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
}

pub(super) struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
    pub upload_range: Option<String>,
    pub content_range: Option<String>,
    pub retry_after: Option<u64>,
}

struct ThrottledReader<'a> {
    data: &'a [u8],
    offset: usize,
    started: Instant,
    rate: Option<u64>,
    check: &'a dyn Fn() -> io::Result<()>,
}

impl Read for ThrottledReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (self.check)()?;
        if self.offset >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        let n = (self.data.len() - self.offset)
            .min(buf.len())
            .min(64 * 1024);
        buf[..n].copy_from_slice(&self.data[self.offset..self.offset + n]);
        self.offset += n;
        throttle(self.started, self.offset as u64, self.rate, self.check)?;
        Ok(n)
    }
}

impl Client {
    pub(super) fn new(https_only: bool) -> Self {
        let mut builder = Agent::config_builder()
            .https_only(https_only)
            .max_redirects(0)
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .accept_encoding("identity")
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_per_write(Some(Duration::from_secs(60)))
            .max_idle_connections(16)
            .max_idle_connections_per_host(8);
        if https_only && let Some(proxy) = Proxy::try_from_env() {
            builder = builder.proxy(Some(proxy));
        }
        Self {
            agent: builder.build().into(),
        }
    }

    pub(super) fn request(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        cap: usize,
        rate: Option<u64>,
        check: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<HttpResponse> {
        check()?;
        if cap > 32 * 1024 * 1024 || rate == Some(0) {
            return Err(bad("invalid cloud transfer"));
        }
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(url.as_str());
        let mut has_content_length = false;
        let mut has_accept_encoding = false;
        for (name, value) in headers {
            if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || name.eq_ignore_ascii_case("host")
            {
                return Err(bad("invalid cloud transfer header"));
            }
            if name.eq_ignore_ascii_case("content-length") {
                has_content_length = true;
            } else if name.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            }
            builder = builder.header(*name, *value);
        }
        if !has_accept_encoding {
            builder = builder.header("Accept-Encoding", "identity");
        }
        if let Some(payload) = body
            && !has_content_length
        {
            builder = builder.header("Content-Length", payload.len().to_string());
        }
        let upload_started = Instant::now();
        let mut upload_reader = body
            .filter(|payload| !payload.is_empty())
            .map(|data| ThrottledReader {
                data,
                offset: 0,
                started: upload_started,
                rate,
                check,
            });
        check()?;
        let mut response = match upload_reader.as_mut() {
            Some(reader) => {
                let request = builder
                    .body(SendBody::from_reader(reader))
                    .map_err(|_| bad("invalid cloud transfer"))?;
                self.agent.run(request).map_err(map_ureq)?
            }
            None => {
                let request = builder
                    .body(SendBody::none())
                    .map_err(|_| bad("invalid cloud transfer"))?;
                self.agent.run(request).map_err(map_ureq)?
            }
        };
        let download_started = Instant::now();
        let status = response.status().as_u16();
        let location = header_value(response.headers(), "location", 16384)?;
        let upload_range = if status == 308 {
            header_value(response.headers(), "range", 96)?
        } else {
            None
        };
        let content_range = header_value(response.headers(), "content-range", 96)?;
        let retry_after = retry_after(response.headers(), status);
        if matches!(status, 200 | 206)
            && let Some(encoding) = header_raw(response.headers(), "content-encoding")
            && !encoding.eq_ignore_ascii_case("identity")
        {
            return Err(bad("unexpected cloud ranged Content-Encoding"));
        }
        let body_cap = if status >= 400 { 64 * 1024 } else { cap };
        let mut reader = response.body_mut().as_reader();
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            check()?;
            let n = reader.read(&mut buf).map_err(map_io)?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > body_cap {
                if status >= 400 {
                    out.clear();
                    break;
                }
                return Err(bad("remote item exceeds size limit"));
            }
            out.extend_from_slice(&buf[..n]);
            throttle(download_started, out.len() as u64, rate, check)?;
        }
        Ok(HttpResponse {
            status,
            body: out,
            location,
            upload_range,
            content_range,
            retry_after,
        })
    }
}

fn header_raw<'a>(headers: &'a ureq::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn header_value(
    headers: &ureq::http::HeaderMap,
    name: &str,
    cap: usize,
) -> io::Result<Option<String>> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(bad("ambiguous cloud response header"));
    }
    let value = first
        .to_str()
        .map_err(|_| bad("invalid cloud response header"))?
        .trim();
    if value.is_empty() || value.len() > cap || value.chars().any(char::is_control) {
        return Err(bad("invalid cloud response header"));
    }
    Ok(Some(value.to_owned()))
}

fn retry_after(headers: &ureq::http::HeaderMap, status: u16) -> Option<u64> {
    if !matches!(status, 429 | 503) {
        return None;
    }
    let mut values = headers.get_all("retry-after").iter();
    let raw = values.next()?.to_str().ok()?.trim();
    if values.next().is_some() {
        return Some(u64::MAX);
    }
    Some(
        super::cloud::parse_retry_after_value(raw, std::time::SystemTime::now()).unwrap_or(u64::MAX),
    )
}

fn throttle(
    started: Instant,
    transferred: u64,
    rate: Option<u64>,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    let Some(rate) = rate.filter(|r| *r > 0) else {
        return Ok(());
    };
    let expected = Duration::from_secs_f64(transferred as f64 / rate as f64);
    while let Some(wait) = expected.checked_sub(started.elapsed()) {
        check()?;
        std::thread::sleep(wait.min(Duration::from_millis(50)));
    }
    check()
}

fn map_ureq(err: ureq::Error) -> io::Error {
    match err {
        ureq::Error::Timeout(_) => io::ErrorKind::TimedOut.into(),
        ureq::Error::Io(e) => map_io(e),
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => {
            io::Error::new(io::ErrorKind::ConnectionAborted, "cloud connection failed")
        }
        ureq::Error::ConnectProxyFailed(_) | ureq::Error::InvalidProxyUrl => {
            io::Error::new(io::ErrorKind::ConnectionAborted, "cloud proxy connection failed")
        }
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) | ureq::Error::TlsRequired => {
            io::Error::new(io::ErrorKind::ConnectionAborted, "cloud TLS connection failed")
        }
        ureq::Error::Protocol(_) => bad("cloud HTTP protocol error"),
        _ => bad("cloud transport request failed"),
    }
}

fn map_io(err: io::Error) -> io::Error {
    match err.kind() {
        io::ErrorKind::TimedOut
        | io::ErrorKind::Interrupted
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::BrokenPipe => err,
        _ => io::Error::new(io::ErrorKind::ConnectionAborted, err),
    }
}
