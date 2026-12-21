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
}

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
        use std::os::unix::fs::MetadataExt;
        fs::create_dir_all(&root)?;
        let path = root.join(format!("{}.lock", self.leaf()));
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

impl CloudPreferences {
    pub(crate) fn load() -> Self {
        root().map(|dir| Self::load_at(&dir)).unwrap_or_default()
    }

    fn load_at(dir: &Path) -> Self {
        let legacy = legacy(dir);
        Self {
            remember_login: CloudPreference::RememberLogin.read(dir, legacy),
            resume_downloads_on_startup: CloudPreference::ResumeDownloads.read(dir, legacy),
        }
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
                resume_downloads_on_startup: true
            }
        );
        fs::write(dir.join(CloudPreference::RememberLogin.leaf()), b"corrupt").unwrap();
        assert!(!CloudPreferences::load_at(&dir).remember_login);
        assert!(CloudPreferences::load_at(&dir).resume_downloads_on_startup);
    }
}
