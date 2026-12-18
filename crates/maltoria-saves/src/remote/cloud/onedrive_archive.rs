//! Dedicated read-only OAuth and transport for an explicitly selected archive.
use super::{
    Authorization, Body, CancelAuthorization, Provider, Registration, Session, Url, bad,
    call_with_range, io, valid_https,
};

pub struct ArchiveRegistration(Registration);
pub struct ArchiveAuthorization(Authorization);
pub struct ArchiveSession(Session);

pub struct ArchiveHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
    pub content_range: Option<String>,
}

pub(super) fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!_-".contains(&b))
}

impl ArchiveRegistration {
    /// Separate desktop registration for Files.Read, never an app-folder token.
    pub fn onedrive() -> io::Result<Self> {
        let id = std::env::var("MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID")
            .ok()
            .or_else(|| option_env!("MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID").map(str::to_owned))
            .filter(|id| {
                uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id.to_lowercase())
            })
            .ok_or_else(|| bad("OneDrive archive OAuth app registration unavailable"))?;
        let existing_backup = Registration::configured(Provider::OneDrive).ok();
        if existing_backup.is_some_and(|backup| backup.id.eq_ignore_ascii_case(&id)) {
            return Err(bad("OneDrive archive requires its own OAuth registration"));
        }
        Ok(Self(Registration {
            provider: Provider::OneDrive,
            id,
            desktop_secret: None,
            onedrive_archive: true,
        }))
    }

    pub fn start(
        self,
        received: &'static str,
        rejected: &'static str,
    ) -> io::Result<ArchiveAuthorization> {
        Ok(ArchiveAuthorization(self.0.start(received, rejected)?))
    }
}

impl ArchiveAuthorization {
    pub fn url(&self) -> &str {
        self.0.url()
    }
    pub fn cancellation(&self) -> CancelAuthorization {
        self.0.cancellation()
    }
    pub fn complete(self, cancelled: &std::sync::atomic::AtomicBool) -> io::Result<ArchiveSession> {
        Ok(ArchiveSession(self.0.complete_inner(Some(cancelled))?))
    }
}

fn response(response: super::Response, content_range: Option<String>) -> ArchiveHttpResponse {
    ArchiveHttpResponse {
        status: response.status,
        body: response.body,
        location: response.location,
        content_range,
    }
}

impl ArchiveSession {
    /// Stable opaque identifier of this personal account's default drive.
    pub fn account(&self) -> &str {
        &self.0.binding
    }

    pub fn graph_get(&self, endpoint: &str, cap: usize) -> io::Result<ArchiveHttpResponse> {
        let url = checked_url(endpoint)?;
        let prefix = format!("/v1.0/drives/{}/", self.account());
        if url.host_str() != Some("graph.microsoft.com") || !url.path().starts_with(&prefix) {
            return Err(bad("unexpected OneDrive archive API origin"));
        }
        let result = self.0.request("GET", &url, &[], None, cap, None)?;
        Ok(response(result, None))
    }

    /// The URL must come from Graph, is never persisted, and is fetched without
    /// bearer credentials, cookies, ambient curl settings, or redirects.
    pub fn content_get(
        &self,
        endpoint: &str,
        start: u64,
        end_exclusive: u64,
    ) -> io::Result<ArchiveHttpResponse> {
        let url = checked_url(endpoint)?;
        if !url.host_str().is_some_and(|host| {
            matches!(host, "storage.live.com" | "files.1drv.com")
                || host.ends_with(".storage.live.com")
                || host.ends_with(".files.1drv.com")
        }) {
            return Err(bad("unexpected OneDrive archive download origin"));
        }
        let size = end_exclusive
            .checked_sub(start)
            .filter(|&n| n > 0 && n <= 4 * 1024 * 1024)
            .ok_or_else(|| bad("invalid OneDrive archive download range"))?;
        let range = format!("bytes={start}-{}", end_exclusive - 1);
        let (result, content_range) = call_with_range(
            "GET",
            &url,
            &[("Range", &range), ("Accept-Encoding", "identity")],
            None,
            Body::None,
            size as usize,
            None,
        )?;
        Ok(response(result, content_range))
    }
}

fn checked_url(endpoint: &str) -> io::Result<Url> {
    if endpoint.len() > 16 * 1024 || endpoint.chars().any(char::is_control) {
        return Err(bad("invalid OneDrive archive URL"));
    }
    let url = Url::parse(endpoint).map_err(|_| bad("invalid OneDrive archive URL"))?;
    if !valid_https(&url) {
        return Err(bad("invalid OneDrive archive origin"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onedrive_archive_consent_does_not_request_backup_or_write_access() {
        let archive = ArchiveRegistration(Registration {
            provider: Provider::OneDrive,
            id: uuid::Uuid::new_v4().to_string(),
            desktop_secret: None,
            onedrive_archive: true,
        });
        let browser = archive.start("Received", "Rejected").unwrap();
        let url = Url::parse(browser.url()).unwrap();
        assert_eq!(
            url.query_pairs().find(|(k, _)| k == "scope").unwrap().1,
            "https://graph.microsoft.com/Files.Read offline_access"
        );
    }

    #[test]
    fn archive_range_receiver_rejects_content_encoding_other_than_identity() {
        let compressed =
            b"HTTP/2 206\r\nContent-Range: bytes 0-1/8\r\nContent-Encoding: gzip\r\n\r\nab\n206";
        assert!(super::super::parse_transfer_with_range(compressed, 2, true, Some(0)).is_err());
    }

    #[test]
    fn content_range_header_has_one_unambiguous_value() {
        let parse = |raw: &[u8]| super::super::parse_transfer_with_range(raw, 2, true, Some(0));
        assert_eq!(
            parse(b"HTTP/2 206\r\nContent-Range: bytes 0-1/8\r\n\r\nab\n206")
                .unwrap()
                .1
                .as_deref(),
            Some("bytes 0-1/8")
        );
        assert!(parse(b"HTTP/2 206\r\nContent-Range: bytes 0-1/8\r\ncontent-range: bytes 0-1/8\r\n\r\nab\n206").is_err());
    }
}
