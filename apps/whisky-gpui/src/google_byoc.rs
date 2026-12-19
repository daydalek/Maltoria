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
fn local_keychain_item() -> security_framework::passwords::PasswordOptions {
    let mut item =
        security_framework::passwords::PasswordOptions::new_generic_password(SERVICE, ACCOUNT);
    // Never match a synchronizable iCloud Keychain item, including on remove.
    item.set_access_synchronized(Some(false));
    item
}

#[cfg(target_os = "macos")]
impl Vault for System {
    fn read(&self) -> Result<Option<Vec<u8>>, Error> {
        match security_framework::passwords::generic_password(local_keychain_item()) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(_) => Err(Error::StoreUnavailable),
        }
    }
    fn write(&self, bytes: &[u8]) -> Result<(), Error> {
        security_framework::passwords::set_generic_password_options(bytes, local_keychain_item())
            .map_err(|_| Error::StoreUnavailable)
    }
    fn remove(&self) -> Result<(), Error> {
        match security_framework::passwords::delete_generic_password_options(local_keychain_item())
        {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err(Error::StoreUnavailable),
        }
    }
}

#[cfg(target_os = "linux")]
fn secret_tool(action: &str, input: Option<&[u8]>) -> Result<Option<Vec<u8>>, Error> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    // A fixed executable and fixed attributes. The credential is never in
    // argv, env or a temp file. No plaintext/keyfile fallback on headless Linux.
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
        cmd.arg("--label=Maltoria Google Drive desktop client");
    }
    cmd.args(["service", SERVICE, "account", ACCOUNT]);
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|_| Error::StoreUnavailable)?;
    if let Some(bytes) = input {
        if child
            .stdin
            .take()
            .is_none_or(|mut pipe| pipe.write_all(bytes).is_err())
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::StoreUnavailable);
        }
    }
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::StoreUnavailable);
            }
        }
    };
    let mut out = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        pipe.take(MAX_INPUT + 1)
            .read_to_end(&mut out)
            .map_err(|_| Error::StoreUnavailable)?;
    }
    let mut diagnostic = [0u8];
    let no_error = child
        .stderr
        .take()
        .is_some_and(|mut pipe| pipe.read(&mut diagnostic).ok() == Some(0));
    if status.success() && out.len() <= MAX_INPUT as usize {
        Ok(Some(out))
    } else if action != "store" && status.code() == Some(1) && out.is_empty() && no_error {
        Ok(None)
    } else {
        Err(Error::StoreUnavailable)
    }
}
#[cfg(target_os = "linux")]
impl Vault for System {
    fn read(&self) -> Result<Option<Vec<u8>>, Error> {
        secret_tool("lookup", None)
    }
    fn write(&self, bytes: &[u8]) -> Result<(), Error> {
        secret_tool("store", Some(bytes)).map(|_| ())
    }
    fn remove(&self) -> Result<(), Error> {
        secret_tool("clear", None).map(|_| ())
    }
}

fn load_from(vault: &impl Vault) -> Result<Option<DesktopClient>, Error> {
    vault
        .read()?
        .map(|bytes| {
            if bytes.len() > MAX_INPUT as usize {
                return Err(Error::StoreUnavailable);
            }
            serde_json::from_slice::<DesktopClient>(&bytes)
                .map_err(|_| Error::StoreUnavailable)?
                .validate()
                .map_err(|_| Error::StoreUnavailable)
        })
        .transpose()
}

fn import_to(path: &Path, vault: &impl Vault) -> Result<(), Error> {
    let mut data = Vec::new();
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::InvalidFile)?;
    let meta = file.metadata().map_err(|_| Error::InvalidFile)?;
    if !meta.is_file() || meta.len() > MAX_INPUT {
        return Err(Error::InvalidFile);
    }
    file.take(MAX_INPUT + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::InvalidFile)?;
    let client = decode_import(&data)?;
    let compact = serde_json::to_vec(&client).map_err(|_| Error::InvalidClient)?;
    // Replace only after a complete, successful import. No write on parse errors.
    vault.write(&compact)
}

pub(crate) fn load() -> Result<Option<DesktopClient>, Error> {
    load_from(&System)
}
pub(crate) fn import_file(path: &Path) -> Result<(), Error> {
    import_to(path, &System)
}
pub(crate) fn forget() -> Result<(), Error> {
    System.remove()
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
        let vault = Memory::default();
        fs::write(&selected, MOCK).unwrap();
        std::os::unix::fs::symlink(&selected, &alias).unwrap();
        assert_eq!(import_to(&alias, &vault), Err(Error::InvalidFile));
        assert_eq!(import_to(&dir, &vault), Err(Error::InvalidFile));
        fs::write(&selected, vec![b' '; MAX_INPUT as usize + 1]).unwrap();
        assert_eq!(import_to(&selected, &vault), Err(Error::InvalidFile));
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
}
