//! Device-only cloud preferences. Grants and client credentials never belong here.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct CloudPreferences {
    pub(crate) remember_login: bool,
    pub(crate) resume_downloads_on_startup: bool,
}

fn path() -> io::Result<PathBuf> {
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
    Ok(root.join("CloudDevicePreferences-v1.json"))
}

impl CloudPreferences {
    pub(crate) fn load() -> Self {
        path()
            .and_then(|file| Self::load_from(&file))
            .unwrap_or_default()
    }

    fn load_from(file: &Path) -> io::Result<Self> {
        let f = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(file)?;
        let m = f.metadata()?;
        if !m.is_file() || m.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        f.take(4097).read_to_end(&mut bytes)?;
        if bytes.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    pub(crate) fn save(self) -> io::Result<()> {
        self.save_to(&path()?)
    }

    fn save_to(self, file: &Path) -> io::Result<()> {
        let parent = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let metadata = fs::symlink_metadata(file);
        match metadata {
            Ok(m) if !m.is_file() => return Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let staged = parent.join(format!(".cloud-prefs-{}.tmp", uuid::Uuid::new_v4()));
        let mut f = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&staged)?;
        let result = (|| {
            let bytes = serde_json::to_vec(&self).map_err(io::Error::other)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            fs::rename(&staged, file)?;
            File::open(parent)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(staged);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_round_trip_with_deny_by_default_for_missing_fields() {
        let file = path()
            .unwrap()
            .with_file_name(format!("prefs-test-{}", uuid::Uuid::new_v4()));
        let prefs = CloudPreferences {
            remember_login: true,
            resume_downloads_on_startup: false,
        };
        prefs.save_to(&file).unwrap();
        assert_eq!(CloudPreferences::load_from(&file).unwrap(), prefs);
        fs::write(&file, b"{}").unwrap();
        assert_eq!(
            CloudPreferences::load_from(&file).unwrap(),
            CloudPreferences::default()
        );
        fs::remove_file(file).unwrap();
    }
}
