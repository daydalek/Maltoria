//! Independent staging files that can share blocks with their source.
//! Callers may stream into an empty fallback only with a full reservation.
use std::{fs::File, io, os::fd::AsRawFd};

/// A failed ioctl may leave partial contents. Keep the descriptor available
/// for stage tracking even when the reservation forbids a streaming fallback.
#[cfg(target_os = "linux")]
pub(super) fn try_clone_into(src: &File, dest: &File) -> bool {
    unsafe { libc::ioctl(dest.as_raw_fd(), libc::FICLONE, src.as_raw_fd()) == 0 }
}

/// Returns a complete clone or a new empty file for the streaming fallback.
/// Neither path overwrites an existing destination or creates a hard link.
pub(super) fn create(src: &File, parent: &File, leaf: &str) -> io::Result<(File, bool)> {
    #[cfg(target_os = "macos")]
    {
        use crate::{invalid, scan};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let name = std::ffi::CString::new(leaf).map_err(|_| invalid("invalid clone name"))?;
        let before = src.metadata()?;
        const CLONE_NOOWNERCOPY: u32 = 0x0002;
        if before.dev() == parent.metadata()?.dev()
            && before.mode() & 0o400 != 0
            && unsafe {
                libc::fclonefileat(
                    src.as_raw_fd(),
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    CLONE_NOOWNERCOPY,
                )
            } == 0
        {
            let file = scan::openat(parent, leaf, libc::O_RDONLY)?;
            let m = file.metadata()?;
            if !m.is_file() || m.nlink() != 1 || m.dev() != before.dev() || m.ino() == before.ino()
            {
                return Err(invalid("invalid staged clone"));
            }
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            return Ok((file, true));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let file = super::create_new_file(parent, leaf, libc::O_RDWR)?;
        let cloned = try_clone_into(src, &file);
        if !cloned {
            file.set_len(0)?;
        }
        Ok((file, cloned))
    }
    #[cfg(not(target_os = "linux"))]
    Ok((super::create_file(parent, leaf)?, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, os::unix::fs::MetadataExt};

    #[test]
    fn staging_has_independent_contents_private_mode_and_no_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let dir = File::open(temp.path()).unwrap();
        let original = temp.path().join("original");
        let copy = temp.path().join("copy");
        let bytes = vec![42; 1024 * 1024];
        fs::write(&original, &bytes).unwrap();
        let src = File::open(&original).unwrap();
        let (mut file, cloned) = create(&src, &dir, "copy").unwrap();
        eprintln!("filesystem clone enabled: {cloned}");
        if !cloned {
            file.write_all(&bytes).unwrap();
        }
        assert_ne!(
            src.metadata().unwrap().ino(),
            file.metadata().unwrap().ino()
        );
        assert_eq!(file.metadata().unwrap().mode() & 0o7777, 0o600);
        assert!(create(&src, &dir, "copy").is_err());
        fs::write(&original, b"modified source").unwrap();
        assert_eq!(fs::read(&copy).unwrap(), bytes);
        fs::write(copy, b"modified copy").unwrap();
        assert_eq!(fs::read(original).unwrap(), b"modified source");
    }
}
