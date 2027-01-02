//! Per-device, user-supplied Google desktop registration. This is not an
//! OAuth account/session: no grants or refresh tokens are serialized here.
//! All OS store calls can block (e.g. keychain unlock); call off the UI thread.
use crate::cloud_archive::google_drive::GoogleArchivePicker;
use maltoria_saves::remote::cloud::Registration;
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

const MAX_INPUT: u64 = 32 * 1024;
const SERVICE: &str = "com.daydalek.Maltoria.google-byoc";
const ACCOUNT: &str = "desktop-client-v1";

/// Fixed, non-secret error categories. Never propagate serde, subprocess
/// diagnostics or imported values to logs, UI or telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidFile,
    InvalidClient,
    StoreUnavailable,
}

/// Non-secret diagnostic classification for `Error::StoreUnavailable` so the
/// UI can give actionable guidance (e.g. installing `libsecret-tools` vs
/// unlocking the OS keyring) without exposing raw subprocess stderr or secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyringIssue {
    /// `/usr/bin/secret-tool` is not installed (Linux: install `libsecret-tools`).
    MissingSecretTool,
    /// Keyring / D-Bus Secret Service is locked, unreachable, or timed out.
    KeyringLocked,
    /// Generic credential store failure.
    Unavailable,
}

mod keyring_diag {
    use super::KeyringIssue;
    use std::sync::atomic::{AtomicU8, Ordering};

    const NONE: u8 = 0;
    const MISSING_SECRET_TOOL: u8 = 1;
    const KEYRING_LOCKED: u8 = 2;
    const UNAVAILABLE: u8 = 3;

    static LAST: AtomicU8 = AtomicU8::new(NONE);

    pub(super) fn clear() {
        LAST.store(NONE, Ordering::Release);
    }

    pub(super) fn record(issue: KeyringIssue) {
        let code = match issue {
            KeyringIssue::MissingSecretTool => MISSING_SECRET_TOOL,
            KeyringIssue::KeyringLocked => KEYRING_LOCKED,
            KeyringIssue::Unavailable => UNAVAILABLE,
        };
        LAST.store(code, Ordering::Release);
    }

    pub(super) fn last() -> Option<KeyringIssue> {
        match LAST.load(Ordering::Acquire) {
            MISSING_SECRET_TOOL => Some(KeyringIssue::MissingSecretTool),
            KEYRING_LOCKED => Some(KeyringIssue::KeyringLocked),
            UNAVAILABLE => Some(KeyringIssue::Unavailable),
            _ => None,
        }
    }
}

pub(crate) fn classify_linux_store_failure(
    spawn_err: Option<std::io::ErrorKind>,
    timed_out: bool,
    has_dbus_session: bool,
    has_stderr: bool,
) -> KeyringIssue {
    if spawn_err == Some(std::io::ErrorKind::NotFound) {
        KeyringIssue::MissingSecretTool
    } else if timed_out {
        KeyringIssue::KeyringLocked
    } else if has_dbus_session && has_stderr {
        KeyringIssue::KeyringLocked
    } else {
        KeyringIssue::Unavailable
    }
}

/// Returns the most recent recorded OS keyring issue, if any.
pub(crate) fn last_keyring_issue() -> Option<KeyringIssue> {
    keyring_diag::last()
}

/// Best-effort non-secret diagnosis when `Error::StoreUnavailable` occurs.
pub(crate) fn diagnose_store_unavailable() -> KeyringIssue {
    if let Some(issue) = keyring_diag::last() {
        return issue;
    }
    #[cfg(target_os = "linux")]
    {
        if !Path::new("/usr/bin/secret-tool").exists() {
            return KeyringIssue::MissingSecretTool;
        }
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            return KeyringIssue::KeyringLocked;
        }
        KeyringIssue::Unavailable
    }
    #[cfg(target_os = "macos")]
    {
        KeyringIssue::KeyringLocked
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        KeyringIssue::Unavailable
    }
}

// Do not derive Debug for any credential container. Store only the two
// validated fields, never arbitrary user-supplied JSON, URIs or file paths.
#[derive(Deserialize, Serialize)]
pub(crate) struct DesktopClient {
    client_id: String,
    client_secret: String,
}
impl DesktopClient {
    fn validate(self) -> Result<Self, Error> {
        let id = self.client_id.strip_suffix(".apps.googleusercontent.com");
        let ascii = |s: &str| {
            !s.is_empty()
                && s.len() <= 512
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if !id.is_some_and(ascii) || !ascii(&self.client_secret) {
            return Err(Error::InvalidClient);
        }
        Ok(self)
    }

    pub(crate) fn save_registration(self) -> Registration {
        Registration::google_desktop(self.client_id, self.client_secret)
    }
    pub(crate) fn archive_picker(self) -> GoogleArchivePicker {
        GoogleArchivePicker::desktop(self.client_id, self.client_secret)
    }
}

fn decode_import(bytes: &[u8]) -> Result<DesktopClient, Error> {
    // Distinguish installed clients from web clients, service accounts and API
    // keys. OAuth endpoints/redirect URI metadata in the file is not used;
    // each runtime pins its endpoints and chooses its own loopback port.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Download {
        installed: DesktopClient,
    }
    if bytes.len() > MAX_INPUT as usize {
        return Err(Error::InvalidFile);
    }
    let data = serde_json::from_slice::<Download>(bytes).map_err(|_| Error::InvalidClient)?;
    data.installed.validate()
}

trait Vault {
    fn read(&self) -> Result<Option<Vec<u8>>, Error>;
    fn write(&self, bytes: &[u8]) -> Result<(), Error>;
    fn remove(&self) -> Result<(), Error>;
}

struct System;
#[cfg(target_os = "macos")]
pub(crate) fn keychain_item(service: &str, account: &str) -> security_framework::passwords::PasswordOptions {
    let mut item =
        security_framework::passwords::PasswordOptions::new_generic_password(service, account);
    // Never match a synchronizable iCloud Keychain item, including on remove.
    item.set_access_synchronized(Some(false));
    item
}

#[cfg(target_os = "macos")]
impl Vault for System {
    fn read(&self) -> Result<Option<Vec<u8>>, Error> {
        match security_framework::passwords::generic_password(keychain_item(SERVICE, ACCOUNT)) {
            Ok(v) => {
                keyring_diag::clear();
                Ok(Some(v))
            }
            Err(e) if e.code() == -25300 => {
                keyring_diag::clear();
                Ok(None) // errSecItemNotFound
            }
            Err(_) => {
                keyring_diag::record(KeyringIssue::KeyringLocked);
                Err(Error::StoreUnavailable)
            }
        }
    }
    fn write(&self, bytes: &[u8]) -> Result<(), Error> {
        security_framework::passwords::set_generic_password_options(
            bytes,
            keychain_item(SERVICE, ACCOUNT),
        )
        .map(|()| keyring_diag::clear())
        .map_err(|_| {
            keyring_diag::record(KeyringIssue::KeyringLocked);
            Error::StoreUnavailable
        })
    }
    fn remove(&self) -> Result<(), Error> {
        match security_framework::passwords::delete_generic_password_options(keychain_item(
            SERVICE, ACCOUNT,
        )) {
            Ok(()) => {
                keyring_diag::clear();
                Ok(())
            }
            Err(e) if e.code() == -25300 => {
                keyring_diag::clear();
                Ok(())
            }
            Err(_) => {
                keyring_diag::record(KeyringIssue::KeyringLocked);
                Err(Error::StoreUnavailable)
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn os_secret_tool(
    action: &str,
    service: &str,
    account: &str,
    input: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, Error> {
    let label = if service == SERVICE {
        "--label=Maltoria Google Drive desktop client"
    } else {
        "--label=Maltoria cloud sign-in"
    };
    os_secret_tool_named(action, service, account, input, label)
}

#[cfg(target_os = "linux")]
pub(crate) fn os_secret_tool_named(
    action: &str,
    service: &str,
    account: &str,
    input: Option<&[u8]>,
    label: &'static str,
) -> Result<Option<Vec<u8>>, Error> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    // A fixed executable and fixed attributes. The credential is never in
    // argv, env or a temp file. No plaintext/keyfile fallback on headless Linux.
    let has_dbus_session = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    let mut cmd = Command::new("/usr/bin/secret-tool");
    cmd.env_clear();
    for key in [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "HOME",
        "LANG",
        "LC_ALL",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.arg(action);
    if action == "store" {
        cmd.arg(label);
    }
    cmd.args(["service", service, "account", account]);
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|err| {
        keyring_diag::record(classify_linux_store_failure(
            Some(err.kind()),
            false,
            has_dbus_session,
            false,
        ));
        Error::StoreUnavailable
    })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or_else(|| {
        keyring_diag::record(KeyringIssue::Unavailable);
        Error::StoreUnavailable
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        keyring_diag::record(KeyringIssue::Unavailable);
        Error::StoreUnavailable
    })?;
    std::thread::scope(|scope| {
        // Drain while secret-tool runs: a valid refresh grant can exceed a
        // single pipe buffer. Neither provider text nor credentials are logged.
        let write = scope.spawn(move || match (input, stdin) {
            (Some(b), Some(mut f)) => f.write_all(b),
            (None, None) => Ok(()),
            _ => Err(std::io::Error::other("credential pipe unavailable")),
        });
        let read = scope.spawn(move || {
            let mut b = Vec::new();
            stdout.take(MAX_INPUT + 1).read_to_end(&mut b).map(|_| b)
        });
        let diagnostic =
            scope.spawn(move || std::io::copy(&mut stderr.take(64 * 1024), &mut std::io::sink()));
        let until = Instant::now() + Duration::from_secs(60);
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    keyring_diag::record(classify_linux_store_failure(
                        None,
                        true,
                        has_dbus_session,
                        false,
                    ));
                    return Err(Error::StoreUnavailable);
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    keyring_diag::record(KeyringIssue::Unavailable);
                    return Err(Error::StoreUnavailable);
                }
            }
        };
        write
            .join()
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?;
        let b = read
            .join()
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?;
        let n = diagnostic
            .join()
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?
            .map_err(|_| {
                keyring_diag::record(KeyringIssue::Unavailable);
                Error::StoreUnavailable
            })?;
        if status.success() && b.len() <= MAX_INPUT as usize {
            keyring_diag::clear();
            Ok(Some(b))
        } else if action != "store" && status.code() == Some(1) && b.is_empty() && n == 0 {
            keyring_diag::clear();
            Ok(None)
        } else {
            keyring_diag::record(classify_linux_store_failure(
                None,
                false,
                has_dbus_session,
                n > 0,
            ));
            Err(Error::StoreUnavailable)
        }
    })
}
#[cfg(target_os = "linux")]
impl Vault for System {
    fn read(&self) -> Result<Option<Vec<u8>>, Error> {
        os_secret_tool("lookup", SERVICE, ACCOUNT, None)
    }
    fn write(&self, bytes: &[u8]) -> Result<(), Error> {
        os_secret_tool("store", SERVICE, ACCOUNT, Some(bytes)).map(|_| ())
    }
    fn remove(&self) -> Result<(), Error> {
        os_secret_tool("clear", SERVICE, ACCOUNT, None).map(|_| ())
    }
}

fn load_from(vault: &impl Vault) -> Result<Option<DesktopClient>, Error> {
    vault
        .read()?
        .map(|bytes| {
            if bytes.len() > MAX_INPUT as usize {
                return Err(Error::InvalidClient);
            }
            serde_json::from_slice::<DesktopClient>(&bytes)
                .map_err(|_| Error::InvalidClient)?
                .validate()
                .map_err(|_| Error::InvalidClient)
        })
        .transpose()
}

fn read_import(path: &Path) -> Result<DesktopClient, Error> {
    use std::os::unix::fs::MetadataExt;
    // Resolve user-selected symlinks safely, then verify the canonical target
    // is a bounded regular file before and after opening with O_NOFOLLOW|O_NONBLOCK.
    let canonical = std::fs::canonicalize(path).map_err(|_| Error::InvalidFile)?;
    let target_meta = std::fs::symlink_metadata(&canonical).map_err(|_| Error::InvalidFile)?;
    if !target_meta.is_file() || target_meta.len() > MAX_INPUT {
        return Err(Error::InvalidFile);
    }
    let mut data = Vec::new();
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&canonical)
        .map_err(|_| Error::InvalidFile)?;
    let meta = file.metadata().map_err(|_| Error::InvalidFile)?;
    if !meta.is_file()
        || meta.len() > MAX_INPUT
        || (meta.dev(), meta.ino()) != (target_meta.dev(), target_meta.ino())
    {
        return Err(Error::InvalidFile);
    }
    file.take(MAX_INPUT + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::InvalidFile)?;
    decode_import(&data)
}
fn store_client(client: &DesktopClient, vault: &impl Vault) -> Result<(), Error> {
    let compact = serde_json::to_vec(&client).map_err(|_| Error::InvalidClient)?;
    // Replace only after a complete, successful import. No write on parse errors.
    vault.write(&compact)
}

#[cfg(test)]
fn import_to(path: &Path, vault: &impl Vault) -> Result<(), Error> {
    replace_client(path, vault, || Ok(()))
}

fn invalidate_google() -> Result<(), Error> {
    let archive = persist::forget(Role::GoogleArchives);
    let saved = persist::forget(Role::GoogleSaves);
    archive.and(saved).map_err(|_| Error::StoreUnavailable)
}

pub(crate) fn load() -> Result<Option<DesktopClient>, Error> {
    load_from(&System)
}
pub(crate) fn import_file(path: &Path) -> Result<(), Error> {
    replace_client(path, &System, invalidate_google)
}
fn replace_client(path: &Path, vault: &impl Vault, invalidate: impl FnOnce() -> Result<(),Error>) -> Result<(),Error> {
    let new = read_import(path)?;
    let old = match load_from(vault) {
        Err(Error::InvalidClient) => None,
        other => other?,
    };
    if !old
        .is_some_and(|old| old.client_id == new.client_id && old.client_secret == new.client_secret)
    {
        invalidate()?;
    }
    store_client(&new, vault)
}
pub(crate) fn forget() -> Result<(), Error> {
    invalidate_google()?;
    Vault::remove(&System)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    #[derive(Default)]
    struct Memory(RefCell<Option<Vec<u8>>>);
    impl Vault for Memory {
        fn read(&self) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.borrow().clone())
        }
        fn write(&self, bytes: &[u8]) -> Result<(), Error> {
            self.0.replace(Some(bytes.to_vec()));
            Ok(())
        }
        fn remove(&self) -> Result<(), Error> {
            self.0.replace(None);
            Ok(())
        }
    }
    const MOCK: &str = r#"{"installed":{"client_id":"demo-123.apps.googleusercontent.com","client_secret":"test-not-real","project_id":"unused","auth_uri":"https://ignored.invalid/"}}"#;

    #[test]
    fn corrupt_local_client_can_be_replaced_by_a_valid_import() {
        let vault = Memory::default();
        vault.write(b"corrupt").unwrap();
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("client.json");
        fs::write(&path, MOCK).unwrap();
        let mut revoked = false;
        replace_client(&path, &vault, || { revoked=true; Ok(()) }).unwrap();
        assert!(revoked && load_from(&vault).unwrap().is_some());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn local_import_same_registration_distinct_authorizations_and_safe_forget() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let selected = dir.join("test.json");
        fs::write(&selected, MOCK).unwrap();
        let vault = Memory::default();
        import_to(&selected, &vault).unwrap();
        assert!(
            !String::from_utf8(vault.read().unwrap().unwrap())
                .unwrap()
                .contains("ignored.invalid")
        );
        let save = load_from(&vault)
            .unwrap()
            .unwrap()
            .save_registration()
            .start("ok", "cancel")
            .unwrap();
        let picker = load_from(&vault)
            .unwrap()
            .unwrap()
            .archive_picker()
            .start()
            .unwrap();
        for (auth, scope, is_picker) in [
            (save.url(), "drive.appdata", false),
            (picker.url().as_str(), "drive.file", true),
        ] {
            let url = url::Url::parse(auth).unwrap();
            let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(url.host_str(), Some("accounts.google.com"));
            assert_eq!(
                query["scope"],
                format!("https://www.googleapis.com/auth/{scope}")
            );
            assert_eq!(query["include_granted_scopes"], "false");
            assert_eq!(query["code_challenge_method"], "S256");
            assert_eq!(query.contains_key("trigger_onepick"), is_picker);
            assert!(!auth.contains("test-not-real"));
        }
        for invalid in [
            r#"{"web":{"client_id":"id","client_secret":"secret"}}"#,
            r#"{"type":"service_account"}"#,
            "API-key",
            "{}",
        ] {
            fs::write(&selected, invalid).unwrap();
            assert_eq!(import_to(&selected, &vault), Err(Error::InvalidClient));
            assert!(load_from(&vault).unwrap().is_some());
        }
        vault.remove().unwrap();
        assert!(load_from(&vault).unwrap().is_none());
        assert!(selected.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unavailable_vault_never_falls_back_to_a_local_file() {
        struct Locked;
        impl Vault for Locked {
            fn read(&self) -> Result<Option<Vec<u8>>, Error> {
                Err(Error::StoreUnavailable)
            }
            fn write(&self, _: &[u8]) -> Result<(), Error> {
                Err(Error::StoreUnavailable)
            }
            fn remove(&self) -> Result<(), Error> {
                Err(Error::StoreUnavailable)
            }
        }
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let source = dir.join("client.json");
        fs::write(&source, MOCK).unwrap();
        assert!(matches!(load_from(&Locked), Err(Error::StoreUnavailable)));
        assert_eq!(import_to(&source, &Locked), Err(Error::StoreUnavailable));
        assert_eq!(fs::read_to_string(&source).unwrap(), MOCK);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn only_bounded_regular_credential_files_and_valid_desktop_ids() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let selected = dir.join("data");
        let alias = dir.join("alias");
        let broken = dir.join("broken");
        let dir_alias = dir.join("dir_alias");
        let fifo = dir.join("fifo");
        let vault = Memory::default();
        fs::write(&selected, MOCK).unwrap();
        std::os::unix::fs::symlink(&selected, &alias).unwrap();
        std::os::unix::fs::symlink(dir.join("missing.json"), &broken).unwrap();
        std::os::unix::fs::symlink(&dir, &dir_alias).unwrap();
        // A symlink to a bounded regular JSON file is accepted safely.
        assert!(import_to(&alias, &vault).is_ok());
        vault.remove().unwrap();
        // Broken symlinks, directories, symlinked directories, FIFOs, and oversized files are rejected.
        assert_eq!(import_to(&broken, &vault), Err(Error::InvalidFile));
        assert_eq!(import_to(&dir, &vault), Err(Error::InvalidFile));
        assert_eq!(import_to(&dir_alias, &vault), Err(Error::InvalidFile));
        let fifo_c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        assert_eq!(import_to(&fifo, &vault), Err(Error::InvalidFile));
        fs::write(&selected, vec![b' '; MAX_INPUT as usize + 1]).unwrap();
        assert_eq!(import_to(&selected, &vault), Err(Error::InvalidFile));
        assert_eq!(import_to(&alias, &vault), Err(Error::InvalidFile));
        assert!(
            decode_import(
                MOCK.replace(".apps.googleusercontent.com", ".example.invalid")
                    .as_bytes()
            )
            .is_err()
        );
        assert!(load_from(&vault).unwrap().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn linux_keyring_issue_classification_distinguishes_missing_tool_locked_and_unavailable() {
        assert_eq!(
            classify_linux_store_failure(Some(std::io::ErrorKind::NotFound), false, true, false),
            KeyringIssue::MissingSecretTool
        );
        assert_eq!(
            classify_linux_store_failure(None, true, true, false),
            KeyringIssue::KeyringLocked
        );
        assert_eq!(
            classify_linux_store_failure(None, false, true, true),
            KeyringIssue::KeyringLocked
        );
        assert_eq!(
            classify_linux_store_failure(None, false, false, true),
            KeyringIssue::Unavailable
        );
        assert_eq!(
            classify_linux_store_failure(Some(std::io::ErrorKind::PermissionDenied), false, false, false),
            KeyringIssue::Unavailable
        );
    }
}

use maltoria_saves::remote::cloud::persist::{self, Role};

#[cfg(not(test))]
const GRANTS: &str = "com.daydalek.Maltoria.cloud-grant";
#[cfg(not(test))]
struct GrantVault {
    _writer: File,
}
#[cfg(not(test))]
fn store_error() -> std::io::Error {
    std::io::Error::other("local credential store unavailable")
}

#[cfg(not(test))]
fn local_account_home() -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut pw = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut scratch = vec![0u8; 64 * 1024];
    // On success POSIX returns a struct with pointers valid in scratch.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            pw.as_mut_ptr(),
            scratch.as_mut_ptr().cast(),
            scratch.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return Err(store_error());
    }
    let home = unsafe { (*result).pw_dir };
    if home.is_null() {
        return Err(store_error());
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(home) }.to_bytes();
    let home = Path::new(std::ffi::OsStr::from_bytes(bytes));
    if !home.is_absolute() {
        return Err(store_error());
    }
    home.canonicalize()
}

// Persist only empty fixed-name fences. The location follows the actual OS
// account, not environment overrides or a portable/synchronized library.
#[cfg(not(test))]
fn private_dir(home: &Path, name: &str, uid: u32) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let dir = home.join(name);
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => File::open(home)?.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(&dir)?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
        return Err(store_error());
    }
    Ok(dir)
}
#[cfg(not(test))]
fn marker_check(p: &Path, uid: u32) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(p) {
        Ok(m)
            if m.is_file()
                && m.uid() == uid
                && m.mode() & 0o077 == 0
                && m.nlink() == 1
                && m.len() == 0 =>
        {
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(store_error()),
    }
}
#[cfg(not(test))]
fn mark(dir: &Path, p: &Path, uid: u32) -> std::io::Result<()> {
    match File::options()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(p)
    {
        Ok(f) => f.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && marker_check(p, uid)? => (),
        Err(e) => return Err(e),
    }
    File::open(dir)?.sync_all()
}
#[cfg(not(test))]
fn unmark(dir: &Path, p: &Path, uid: u32) -> std::io::Result<()> {
    if marker_check(p, uid)? {
        std::fs::remove_file(p)?;
    }
    File::open(dir)?.sync_all()
}
#[cfg(not(test))]
pub(crate) fn writer_lock(at: &Path, uid: u32, namespace: &str) -> std::io::Result<File> {
    use std::os::unix::fs::MetadataExt;
    let dir = private_dir(at, &format!("maltoria-{namespace}-{uid}"), uid)?;
    let writer = File::options()
        .write(true)
        .read(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(dir.join("writer.lock"))?;
    let m = writer.metadata()?;
    if !m.is_file() || m.uid() != uid || m.mode() & 0o077 != 0 || m.nlink() != 1 || m.len() != 0 {
        return Err(store_error());
    }
    writer.try_lock().map_err(|_| store_error())?;
    Ok(writer)
}
#[cfg(not(test))]
fn marker(role: Role) -> std::io::Result<(std::path::PathBuf, std::path::PathBuf, u32)> {
    let uid = unsafe { libc::geteuid() };
    let dir = private_dir(&local_account_home()?, ".maltoria-cloud-grants", uid)?;
    let p = dir.join(role.name());
    Ok((dir, p, uid))
}
#[cfg(not(test))]
macro_rules! journal_methods {
    () => {
        fn blocked(&self, role: Role) -> std::io::Result<bool> {
            let (_, p, uid) = marker(role)?;
            marker_check(&p, uid)
        }
        fn fence(&self, role: Role) -> std::io::Result<()> {
            let (dir, p, uid) = marker(role)?;
            mark(&dir, &p, uid)
        }
        fn unfence(&self, role: Role) -> std::io::Result<()> {
            let (dir, p, uid) = marker(role)?;
            unmark(&dir, &p, uid)
        }
    };
}

#[cfg(not(test))]
pub(crate) fn init_grant_store() {
    // One writer across launches, even if the second copy uses another
    // TMPDIR. Secondary copies remain session-only and cannot erase grants.
    if let Ok(lock) = writer_lock(Path::new("/tmp"), unsafe { libc::geteuid() }, "oauth") {
        persist::install_vault(Box::new(GrantVault { _writer: lock }));
    }
}
#[cfg(test)]
pub(crate) fn init_grant_store() {} // Synthetic auth must not touch a developer's real grant.

#[cfg(all(target_os = "macos", not(test)))]
impl persist::Vault for GrantVault {
    journal_methods!();
    fn read(&self, r: Role) -> std::io::Result<Option<Vec<u8>>> {
        match security_framework::passwords::generic_password(keychain_item(GRANTS, r.name())) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err(store_error()),
        }
    }
    fn write(&self, r: Role, b: &[u8]) -> std::io::Result<()> {
        security_framework::passwords::set_generic_password_options(
            b,
            keychain_item(GRANTS, r.name()),
        )
        .map_err(|_| store_error())
    }
    fn remove(&self, r: Role) -> std::io::Result<()> {
        match security_framework::passwords::delete_generic_password_options(keychain_item(
            GRANTS,
            r.name(),
        )) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err(store_error()),
        }
    }
}
#[cfg(all(target_os = "linux", not(test)))]
impl persist::Vault for GrantVault {
    journal_methods!();
    fn read(&self, r: Role) -> std::io::Result<Option<Vec<u8>>> {
        os_secret_tool("lookup", GRANTS, r.name(), None).map_err(|_| store_error())
    }
    fn write(&self, r: Role, b: &[u8]) -> std::io::Result<()> {
        os_secret_tool("store", GRANTS, r.name(), Some(b))
            .map(|_| ())
            .map_err(|_| store_error())
    }
    fn remove(&self, r: Role) -> std::io::Result<()> {
        os_secret_tool("clear", GRANTS, r.name(), None)
            .map(|_| ())
            .map_err(|_| store_error())
    }
}
