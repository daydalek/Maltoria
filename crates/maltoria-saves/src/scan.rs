pub mod discovery;
use crate::{
    Entry, MAX_ENTRIES, MAX_FILE_BYTES, MAX_LOCATIONS, Progress, Source, Stage, invalid,
    portable_relative, safe_component,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::{CStr, CString},
    fs::{File, Metadata},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd, IntoRawFd},
        unix::fs::MetadataExt,
    },
    path::{Component, Path},
};

/// Only a regular Finder metadata file is not a repository record. Never
/// exempt a directory, link, or arbitrary unknown name from validation.
pub(crate) fn finder_metadata(entry: &std::fs::DirEntry) -> io::Result<bool> {
    Ok(entry.file_name() == ".DS_Store" && entry.file_type()?.is_file())
}
fn cstr(s: &str) -> io::Result<CString> {
    CString::new(s).map_err(|_| invalid("NUL in path"))
}
pub(crate) fn openat(parent: &File, name: &str, flags: i32) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            cstr(name)?.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn entry_identity(parent: &File, name: &str) -> io::Result<(u64, u64)> {
    let stat = entry_stat(parent, name)?;
    Ok((stat.st_dev as u64, stat.st_ino as u64))
}
pub(crate) fn entry_stat(parent: &File, name: &str) -> io::Result<libc::stat> {
    let name = cstr(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let status = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() })
}
pub(crate) fn open_abs(path: &Path, directory: bool) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(invalid("expected absolute physical path"));
    }
    let mut parent = File::open("/")?;
    let mut walk = path.components().peekable();
    while let Some(c) = walk.next() {
        match c {
            Component::RootDir => {}
            Component::Normal(s) => {
                parent = openat(
                    &parent,
                    s.to_str().ok_or_else(|| invalid("non-UTF8 path"))?,
                    if directory || walk.peek().is_some() {
                        libc::O_DIRECTORY
                    } else {
                        libc::O_RDONLY
                    },
                )?
            }
            _ => return Err(invalid("unexpected path component")),
        }
    }
    Ok(parent)
}
struct Dir(*mut libc::DIR);
impl Drop for Dir {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}
pub(crate) fn names(fd: &File, max: usize) -> io::Result<Vec<String>> {
    read_names(fd, max, true)
}
// Used by restore's exact-mode freshness validation; ordinary capture
// intentionally uses the portable view above.
pub(crate) fn names_native(fd: &File, max: usize) -> io::Result<Vec<String>> {
    read_names(fd, max, false)
}
fn read_names(fd: &File, max: usize, portable: bool) -> io::Result<Vec<String>> {
    let independent = openat(fd, ".", libc::O_DIRECTORY)?.into_raw_fd();
    let p = unsafe { libc::fdopendir(independent) };
    if p.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(independent) };
        return Err(e);
    }
    let d = Dir(p);
    let mut files = vec![];
    loop {
        #[cfg(target_os = "linux")]
        let errno = unsafe { libc::__errno_location() };
        #[cfg(target_os = "macos")]
        let errno = unsafe { libc::__error() };
        unsafe { *errno = 0 };
        let ent = unsafe { libc::readdir(d.0) };
        if ent.is_null() {
            if unsafe { *errno } != 0 {
                return Err(io::Error::last_os_error());
            }
            break;
        }
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) }
            .to_str()
            .map_err(|_| invalid("non-UTF8 save filename"))?;
        if matches!(name, "." | "..") || portable && name == ".DS_Store" {
            continue;
        }
        if portable && !safe_component(name) {
            return Err(crate::FilenameIssue::NotPortable(name.to_owned()).into());
        }
        if files.len()>=max {return Err(invalid("too many directory entries"));}
        files.push(name.to_owned());
    }
    files.sort();
    Ok(files)
}
/// Identify the mount of an already opened descriptor. Linux's mount ID
/// distinguishes bind mounts that share the original device number.
#[cfg(target_os = "linux")]
pub(crate) fn mount_id(fd: &File) -> io::Result<u64> {
    use std::io::{BufRead, BufReader};

    let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
    let result = unsafe {
        libc::syscall(
            libc::SYS_statx,
            fd.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_STATX_DONT_SYNC,
            libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    if result == 0 {
        // Successful statx initializes the requested struct; the mask tells
        // whether this particular kernel supports mount IDs.
        let stat = unsafe { stat.assume_init() };
        if stat.stx_mask & libc::STATX_MNT_ID != 0 {
            return Ok(stat.stx_mnt_id);
        }
    } else {
        let e = io::Error::last_os_error();
        if !matches!(
            e.raw_os_error(),
            Some(libc::ENOSYS | libc::EINVAL | libc::EPERM | libc::EACCES | libc::EOPNOTSUPP)
        ) {
            return Err(e);
        }
    }
    // Keep the same check on older Linux kernels or under a statx-only
    // restriction. If both interfaces are unavailable, fail closed.
    let info = File::open(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    for line in BufReader::new(info).lines() {
        if let Some(value) = line?.strip_prefix("mnt_id:") {
            return value
                .trim()
                .parse()
                .map_err(|_| invalid("invalid mount ID"));
        }
    }
    Err(invalid("cannot establish the mount of the save path"))
}
#[cfg(target_os = "macos")]
pub(crate) fn mount_id(fd: &File) -> io::Result<u64> {
    // The descriptor's device number detects distinct filesystem volumes.
    // It does not identify separate mounts which expose the same st_dev.
    Ok(fd.metadata()?.dev())
}

#[cfg(target_os = "linux")]
fn is_overlayfs(fd: &File) -> bool {
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `fd` is an open file descriptor and `st` is valid writable storage.
    let rc = unsafe { libc::fstatfs(fd.as_raw_fd(), st.as_mut_ptr()) };
    if rc != 0 {
        return false;
    }
    let st = unsafe { st.assume_init() };
    // Linux OVERLAYFS_SUPER_MAGIC (0x794c7630): overlayfs assigns a synthetic
    // st_dev to merged directories and the underlying st_dev to regular files
    // within the exact same mount_id.
    st.f_type as u64 == 0x794c_7630
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scope {
    device: u64,
    mount: u64,
}
impl Scope {
    fn of(node: &File, m: &Metadata) -> io::Result<Self> {
        let mount = mount_id(node)?;
        #[cfg(target_os = "linux")]
        let device = if is_overlayfs(node) { mount } else { m.dev() };
        #[cfg(not(target_os = "linux"))]
        let device = m.dev();
        Ok(Self { device, mount })
    }
    fn contains(self, child: Self) -> io::Result<()> {
        if self != child {
            return Err(invalid("save path crosses a nested mount or filesystem"));
        }
        Ok(())
    }
}

pub(crate) fn fingerprint(m: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}
pub(crate) fn hash(
    f: &mut File,
    size: u64,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> io::Result<String> {
    let mut sha = Sha256::new();
    let mut count = 0;
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > size {
            return Err(invalid("file grew during capture"));
        }
        sha.update(&buf[..n]);
        progress(count)?
    }
    if count != size {
        return Err(invalid("file size changed"));
    }
    Ok(format!("{:x}", sha.finalize()))
}
pub(crate) fn scan(
    sources: &[Source],
    repository: &Path,
    observer: &mut dyn FnMut(Progress) -> io::Result<()>,
    file: &mut dyn FnMut(
        &mut File,
        &str,
        u64,
        &mut dyn FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<()>,
) -> io::Result<(Vec<Entry>, u64)> {
    // Retry only a quieting directory timestamp/membership race, never a
    // redirected selector, a changed approved root inode or arbitrary I/O.
    let original=sources.iter().map(|s|s.open_root()?.metadata().map(|m|(m.dev(),m.ino()))).collect::<io::Result<Vec<_>>>()?;
    for attempt in 0..3 {
        match scan_once(sources,repository,observer,file) {
            Err(e) if attempt<2 && e.get_ref().is_some_and(|p|p.is::<DirectoryChanged>()) => {
                std::thread::sleep(std::time::Duration::from_millis(25*(attempt+1)));
                for (src,id) in sources.iter().zip(&original) {
                    let m=src.open_root()?.metadata()?;
                    if (m.dev(),m.ino())!=*id {return Err(invalid("save root replaced during capture"));}
                }
            },
            other => return other,
        }
    }
    unreachable!()
}
#[derive(Debug)]
struct DirectoryChanged;
impl std::fmt::Display for DirectoryChanged {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("save directory changed during capture; retry after the game exits")}
}
impl std::error::Error for DirectoryChanged {}
fn scan_once(
    sources: &[Source],
    repository: &Path,
    observer: &mut dyn FnMut(Progress) -> io::Result<()>,
    file: &mut dyn FnMut(
        &mut File,
        &str,
        u64,
        &mut dyn FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<()>,
) -> io::Result<(Vec<Entry>, u64)> {
    if sources.is_empty() || sources.len() > MAX_LOCATIONS {
        return Err(invalid("invalid number of save locations"));
    }
    let mut entries = vec![];
    let mut count = 0u64;
    let mut roots = BTreeSet::new();
    for src in sources {
        let root = &src.physical;
        crate::restore::check_host_target(root)?;
        if root.parent().is_none() || crate::restore::overlap_or_uncertain(root, repository) {
            return Err(invalid("source overlaps repository or filesystem root"));
        }
        let d = src.open_root()?;
        let ident = d.metadata()?;
        if !roots.insert((ident.dev(), ident.ino())) {
            return Err(invalid("duplicate physical directory in set"));
        }
        let scope = Scope::of(&d, &ident)?;
        // An explicitly selected root may itself be a mount. Bounded descent
        // starts at that descriptor; it does not inherit its parent's scope.
        walk(
            &d,
            &ident,
            scope,
            "",
            &src.location.id,
            &mut entries,
            &mut count,
            observer,
            file,
        )?;
        // The root may have been moved or over-mounted through an ancestor.
        // Re-resolve its original absolute binding, still without symlinks.
        let bound = src.open_root()?;
        let actual = bound.metadata()?;
        scope.contains(Scope::of(&bound, &actual)?)?;
        if ident.is_dir() && (ident.dev(),ident.ino())==(actual.dev(),actual.ino()) && fingerprint(&ident)!=fingerprint(&actual){
            return Err(io::Error::other(DirectoryChanged));
        }
        if fingerprint(&ident) != fingerprint(&actual) {
            return Err(invalid("save root changed during capture"));
        }
    }
    entries.sort_by(|a, b| (&a.location_id, &a.path).cmp(&(&b.location_id, &b.path)));
    Ok((entries, count))
}
fn walk(
    node: &File,
    m: &Metadata,
    scope: Scope,
    path: &str,
    location: &str,
    entries: &mut Vec<Entry>,
    count: &mut u64,
    observer: &mut dyn FnMut(Progress) -> io::Result<()>,
    file: &mut dyn FnMut(
        &mut File,
        &str,
        u64,
        &mut dyn FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<()>,
) -> io::Result<()> {
    if entries.len() >= MAX_ENTRIES || !portable_relative(path) {
        return Err(invalid("manifest limit exceeded"));
    }
    let files = entries.len() as u64;
    observer(Progress {
        stage: Stage::Enumerate,
        files,
        bytes: *count,
    })?;
    let (object, size) = if m.is_dir() {
        unchanged_directory(node, m)?;
        entries.push(Entry {
            location_id: location.into(),
            path: path.into(),
            object: None,
            size: 0,
        });
        for name in names(node, MAX_ENTRIES - entries.len())? {
            let expected = entry_identity(node, &name)?;
            let child = openat(node, &name, libc::O_RDONLY)?;
            let child_meta = child.metadata()?;
            scope.contains(Scope::of(&child, &child_meta)?)?;
            // Tie the lookup to the opened node even on filesystems with
            // coarse directory timestamps. Use stat, not readdir's d_ino,
            // because not all filesystems report equivalent inode numbers.
            if expected != (child_meta.dev(), child_meta.ino()) {
                return Err(invalid("save entry changed during lookup"));
            }
            unchanged_directory(node, m)?;
            walk(
                &child,
                &child_meta,
                scope,
                &if path.is_empty() {
                    name
                } else {
                    format!("{path}/{name}")
                },
                location,
                entries,
                count,
                observer,
                file,
            )?
        }
        return unchanged_directory(node, m);
    } else if m.is_file() && m.len() <= MAX_FILE_BYTES {
        // A regular hard link is read as bytes, not traversed. Never preserve
        // its link topology or grant write access to another name.
        if m.nlink()==0 || m.nlink()!=node.metadata()?.nlink(){return Err(invalid("save file link count changed"));}
        let mut reader = node.try_clone()?;
        let h = hash(&mut reader, m.len(), &mut |read| {
            observer(Progress {
                stage: Stage::Hash,
                files,
                bytes: *count + read,
            })
        })?;
        if reader.metadata()?.nlink() != m.nlink() {
            return Err(invalid("save file has multiple links"));
        }
        file(&mut reader, &h, m.len(), observer)?;
        let after = reader.metadata()?;
        if after.nlink() != m.nlink() || fingerprint(&after) != fingerprint(m) {
            return Err(invalid("save file changed during capture"));
        }
        *count = count
            .checked_add(m.len())
            .ok_or_else(|| invalid("size overflow"))?;
        (Some(h), m.len())
    } else {
        return Err(invalid("special or oversized file"));
    };
    entries.push(Entry {
        location_id: location.into(),
        path: path.into(),
        object,
        size,
    });
    Ok(())
}

fn unchanged_directory(node: &File, start: &Metadata) -> io::Result<()> {
    if fingerprint(&node.metadata()?) != fingerprint(start) {
        return Err(io::Error::other(DirectoryChanged));
    }
    Ok(())
}

#[cfg(test)]
#[path = "scan/capture_membership_tests.rs"]
mod capture_membership_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nested_mount_and_device_boundaries_are_rejected() {
        let scope = Scope {
            device: 1,
            mount: 2,
        };
        assert!(scope.contains(scope).is_ok());
        assert!(
            scope
                .contains(Scope {
                    device: 1,
                    mount: 3
                })
                .is_err()
        );
        assert!(
            scope
                .contains(Scope {
                    device: 4,
                    mount: 2
                })
                .is_err()
        );
    }

    #[test]
    fn ordinary_capture_retries_transient_directory_churn_and_requires_a_quiet_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("saves")).unwrap();
        fs::write(root.join("saves/slot"), b"first slot").unwrap();
        let src = Source {
            location: crate::Location {
                id: crate::new_id(),
                ..Default::default()
            },
            physical: root.join("saves"),
        };
        let baseline = scan(
            std::slice::from_ref(&src),
            &root.join("repository"),
            &mut |_| Ok(()),
            &mut |_, _, _, _| Ok(()),
        )
        .unwrap();
        assert_eq!(baseline.1, b"first slot".len() as u64);
        let mut hashes = 0;
        let mut disturbed=false;
        let changed = scan(
            std::slice::from_ref(&src),
            &root.join("repository"),
            &mut |p| {
                if p.stage == Stage::Enumerate && p.files == 0 && !disturbed {
                    disturbed=true;
                    fs::create_dir(src.physical.join("additional-slot-directory"))?;
                }
                Ok(())
            },
            &mut |_, _, _, _| {
                hashes += 1;
                Ok(())
            },
        );
        let (entries,_)=changed.unwrap();
        assert!(entries.iter().any(|e|e.path=="additional-slot-directory"));
        assert_eq!(hashes,1);
    }

    #[test]
    fn native_names_keep_finder_metadata_while_capture_skips_it() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".DS_Store"), b"metadata").unwrap();
        fs::write(tmp.path().join("save.bin"), b"save").unwrap();
        let d = File::open(tmp.path()).unwrap();
        assert_eq!(names(&d, 2).unwrap(), ["save.bin"]);
        assert_eq!(names_native(&d, 2).unwrap(), [".DS_Store", "save.bin"]);
    }
}
