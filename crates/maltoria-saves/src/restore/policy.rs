//! Local OS policy for selected save folders. The selector is not authority
//! to target a home root, credentials folder or system directory.
use super::{clean, covers, err};
use std::{
    ffi::CStr,
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
fn os_home() -> io::Result<PathBuf> {
    // Query by effective uid; HOME is mutable and may be unset or an alias.
    let mut size = 4096;
    loop {
        let mut buf = vec![0u8; size];
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = std::ptr::null_mut();
        let rc = unsafe {
            libc::getpwuid_r(
                libc::geteuid(),
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && size < 1024 * 1024 {
            size *= 2;
            continue;
        }
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        if result.is_null() {
            return Err(err(
                "cannot determine account home; refusing save selection",
            ));
        }
        let dir = unsafe { (*result).pw_dir };
        if dir.is_null() {
            return Err(err("account record has no home directory"));
        }
        let raw = unsafe { CStr::from_ptr(dir) }.to_bytes();
        return Ok(PathBuf::from(std::ffi::OsStr::from_bytes(raw)));
    }
}
fn homes(system: &Path, env: Option<&Path>) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    for p in std::iter::once(system).chain(env) {
        clean(p)?;
        let p = fs::canonicalize(p)?;
        if !p.is_dir() || p.parent().is_none() {
            return Err(err("home directory cannot be safely identified"));
        }
        if !result.contains(&p) {
            result.push(p);
        }
    }
    Ok(result)
}
fn restricted_home(p: &Path, home: &Path) -> bool {
    covers(p, home)
        // File locations must not turn shell startup files into restore targets.
        || (p.parent() == Some(home) && p.file_name().is_some_and(|n| n.as_bytes().starts_with(b".")))
        || [
            ".ssh",
            ".gnupg",
            ".aws",
            ".config/systemd",
            "Library/LaunchAgents",
            "Library/Keychains",
        ]
        .iter()
        .any(|v| covers(&home.join(v), p))
        || [
            "Documents",
            "Desktop",
            "Downloads",
            "Library",
            ".config",
            ".local",
        ]
        .iter()
        .any(|s| {
            let d = home.join(s);
            covers(&d, p) && covers(p, &d)
        })
}
pub(crate) fn check_host_target(p: &Path) -> io::Result<()> {
    clean(p)?;
    let env = std::env::var_os("HOME").map(PathBuf::from);
    let roots = homes(&os_home()?, env.as_deref())?;
    if [
        "/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/dev",
        "/proc",
        "/sys",
        "/boot",
        "/root",
        "/System",
        "/Library",
        "/Applications",
        "/private/etc",
        "/private/var/db",
    ]
    .iter()
    .any(|s| covers(Path::new(s), p))
        || roots.iter().any(|h| restricted_home(p, h))
    {
        return Err(err(
            "select a narrow save folder outside protected system and home locations",
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_and_configured_homes_protect_aliases_but_allow_a_game_subfolder() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let actual = root.join("account");
        let alias = root.join("homealias");
        fs::create_dir(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, &alias).unwrap();
        for env in [Some(alias.as_path()), None] {
            let h = homes(&actual, env).unwrap();
            assert_eq!(h, vec![actual.clone()]);
            assert!(restricted_home(&actual.join("Documents"), &h[0]));
            assert!(restricted_home(&actual.join(".SSH/keys"), &h[0]));
            assert!(restricted_home(&actual.join(".bashrc"), &h[0]));
            assert!(!restricted_home(&actual.join("Documents/my-game"), &h[0]));
        }
        assert!(homes(&actual, Some(&root.join("offline"))).is_err());
    }
}
