//! Device-only cloud preferences. Grants and client credentials never belong here.
use crate::cloud_archive::{atomic_json, read_json};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct CloudPreferences {
    pub(crate) remember_login: bool,
    pub(crate) resume_downloads_on_startup: bool,
    #[serde(default)]
    pub(crate) auto_cleanup_archive_downloads: Option<bool>,
}

const AUTO_CLEANUP_ARCHIVE_LEAF: &str = "CloudAutoCleanupArchive-v2";

fn root() -> io::Result<PathBuf> {
    #[cfg(not(test))]
    let root = crate::saves::store_root()?
        .parent()
        .and_then(Path::parent)
        .ok_or(io::ErrorKind::NotFound)?
        .to_path_buf();
    #[cfg(test)]
    let root = {
        static FIXTURE: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
            std::env::temp_dir().join(format!("maltoria-cloud-prefs-{}", uuid::Uuid::new_v4()))
        });
        FIXTURE.clone()
    };
    Ok(root)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloudPreference {
    RememberLogin,
    ResumeDownloads,
}

pub(crate) struct PreferenceEdit {
    key: CloudPreference,
    root: PathBuf,
    _lock: File,
}

fn lock_leaf(root: &Path, leaf: &str) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;
    fs::create_dir_all(root)?;
    let path = root.join(format!("{leaf}.lock"));
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let held = lock.metadata()?;
    let current = fs::symlink_metadata(path)?;
    if !held.is_file()
        || held.nlink() != 1
        || held.dev() != current.dev()
        || held.ino() != current.ino()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    lock.try_lock().map_err(io::Error::from)?;
    Ok(lock)
}

impl CloudPreference {
    fn leaf(self) -> &'static str {
        match self {
            Self::RememberLogin => "CloudRememberLogin-v2",
            Self::ResumeDownloads => "CloudResumeDownloads-v2",
        }
    }

    fn read(self, root: &Path, legacy: CloudPreferences) -> bool {
        match read_json::<bool>(&root.join(self.leaf()), 4096) {
            Ok(Some(value)) => value,
            Ok(None) => match self {
                Self::RememberLogin => legacy.remember_login,
                Self::ResumeDownloads => legacy.resume_downloads_on_startup,
            },
            // A present but unreadable/corrupt v2 leaf cannot resurrect a v1 ON.
            Err(_) => false,
        }
    }

    pub(crate) fn edit(self) -> io::Result<PreferenceEdit> {
        self.edit_at(root()?)
    }

    fn edit_at(self, root: PathBuf) -> io::Result<PreferenceEdit> {
        let lock = lock_leaf(&root, self.leaf())?;
        Ok(PreferenceEdit {
            key: self,
            root,
            _lock: lock,
        })
    }
}

impl PreferenceEdit {
    pub(crate) fn value(&self) -> bool {
        self.key.read(&self.root, legacy(&self.root))
    }
    pub(crate) fn write(&self, value: bool) -> io::Result<()> {
        write_json(&self.root.join(self.key.leaf()), &value)
    }
}

fn read_auto_cleanup_archive_downloads(dir: &Path, legacy: CloudPreferences) -> Option<bool> {
    match read_json::<Option<bool>>(&dir.join(AUTO_CLEANUP_ARCHIVE_LEAF), 4096) {
        Ok(Some(value)) => value,
        Ok(None) => legacy.auto_cleanup_archive_downloads,
        // A corrupt leaf degrades safely to asking the user rather than auto-deleting.
        Err(_) => None,
    }
}

impl CloudPreferences {
    pub(crate) fn load() -> Self {
        root().map(|dir| Self::load_at(&dir)).unwrap_or_default()
    }

    fn load_at(dir: &Path) -> Self {
        let legacy = legacy(dir);
        Self {
            remember_login: CloudPreference::RememberLogin.read(dir, legacy),
            resume_downloads_on_startup: CloudPreference::ResumeDownloads.read(dir, legacy),
            auto_cleanup_archive_downloads: read_auto_cleanup_archive_downloads(dir, legacy),
        }
    }

    /// Persist the user's post-install Cloud Archive temporary download cleanup
    /// preference (`Some(true)` = auto-clean, `Some(false)` = keep, `None` = ask).
    pub(crate) fn set_auto_cleanup_archive_downloads(value: Option<bool>) -> io::Result<()> {
        Self::set_auto_cleanup_archive_downloads_at(&root()?, value)
    }

    fn set_auto_cleanup_archive_downloads_at(dir: &Path, value: Option<bool>) -> io::Result<()> {
        let _lock = lock_leaf(dir, AUTO_CLEANUP_ARCHIVE_LEAF)?;
        write_json(&dir.join(AUTO_CLEANUP_ARCHIVE_LEAF), &value)
    }

    /// Explicitly enable `remember_login` when the user opts into automatic
    /// Cloud Saves sync so reconnect survives app restarts. Returns `Ok(true)`
    /// if the preference was flipped from `false` to `true`, or `Ok(false)` if
    /// it was already enabled.
    pub(crate) fn enable_remember_login_for_cloud_saves() -> io::Result<bool> {
        Self::enable_remember_login_for_cloud_saves_at(root()?)
    }

    fn enable_remember_login_for_cloud_saves_at(dir: PathBuf) -> io::Result<bool> {
        let edit = CloudPreference::RememberLogin.edit_at(dir)?;
        if edit.value() {
            return Ok(false);
        }
        edit.write(true)?;
        Ok(true)
    }
}

fn legacy(dir: &Path) -> CloudPreferences {
    read_json(&dir.join("CloudDevicePreferences-v1.json"), 4096)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn write_json(file: &Path, value: &impl Serialize) -> io::Result<()> {
    let parent = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    atomic_json(file, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_migrate_independently_without_republishing_stale_values() {
        let dir = root().unwrap().join(uuid::Uuid::new_v4().to_string());
        assert_eq!(CloudPreferences::load_at(&dir), CloudPreferences::default());
        let old = CloudPreferences {
            remember_login: true,
            resume_downloads_on_startup: false,
            auto_cleanup_archive_downloads: None,
        };
        write_json(&dir.join("CloudDevicePreferences-v1.json"), &old).unwrap();
        assert_eq!(CloudPreferences::load_at(&dir), old);
        let stale_snapshot = CloudPreferences::load_at(&dir);
        let remember = CloudPreference::RememberLogin.edit_at(dir.clone()).unwrap();
        let resume = CloudPreference::ResumeDownloads
            .edit_at(dir.clone())
            .unwrap();
        assert!(remember.value() && !resume.value());
        assert!(CloudPreference::RememberLogin.edit_at(dir.clone()).is_err());
        remember.write(false).unwrap();
        resume
            .write(!stale_snapshot.resume_downloads_on_startup)
            .unwrap();
        assert_eq!(
            CloudPreferences::load_at(&dir),
            CloudPreferences {
                remember_login: false,
                resume_downloads_on_startup: true,
                auto_cleanup_archive_downloads: None,
            }
        );
        fs::write(dir.join(CloudPreference::RememberLogin.leaf()), b"corrupt").unwrap();
        assert!(!CloudPreferences::load_at(&dir).remember_login);
        assert!(CloudPreferences::load_at(&dir).resume_downloads_on_startup);
    }

    #[test]
    fn auto_cleanup_archive_downloads_persists_independently_and_degrades_safely() {
        let dir = root().unwrap().join(uuid::Uuid::new_v4().to_string());
        // Legacy JSON without the new field still deserializes cleanly to None.
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("CloudDevicePreferences-v1.json"),
            br#"{"remember_login":true,"resume_downloads_on_startup":false}"#,
        )
        .unwrap();
        let loaded = CloudPreferences::load_at(&dir);
        assert!(loaded.remember_login);
        assert_eq!(loaded.auto_cleanup_archive_downloads, None);

        CloudPreferences::set_auto_cleanup_archive_downloads_at(&dir, Some(true)).unwrap();
        assert_eq!(
            CloudPreferences::load_at(&dir).auto_cleanup_archive_downloads,
            Some(true)
        );
        CloudPreferences::set_auto_cleanup_archive_downloads_at(&dir, Some(false)).unwrap();
        assert_eq!(
            CloudPreferences::load_at(&dir).auto_cleanup_archive_downloads,
            Some(false)
        );
        CloudPreferences::set_auto_cleanup_archive_downloads_at(&dir, None).unwrap();
        assert_eq!(
            CloudPreferences::load_at(&dir).auto_cleanup_archive_downloads,
            None
        );

        fs::write(dir.join(AUTO_CLEANUP_ARCHIVE_LEAF), b"corrupt").unwrap();
        assert_eq!(
            CloudPreferences::load_at(&dir).auto_cleanup_archive_downloads,
            None
        );
        assert!(CloudPreferences::load_at(&dir).remember_login);
    }

    #[test]
    fn enable_remember_login_for_cloud_saves_is_explicit_and_idempotent() {
        let dir = root().unwrap().join(uuid::Uuid::new_v4().to_string());
        assert!(!CloudPreferences::load_at(&dir).remember_login);
        assert!(CloudPreferences::enable_remember_login_for_cloud_saves_at(dir.clone()).unwrap());
        assert!(CloudPreferences::load_at(&dir).remember_login);
        assert!(!CloudPreferences::enable_remember_login_for_cloud_saves_at(dir.clone()).unwrap());
        assert!(CloudPreferences::load_at(&dir).remember_login);
    }
}
