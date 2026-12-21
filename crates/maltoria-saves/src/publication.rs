//! Publish a verified file or directory relative to one opened destination
//! directory. Private staging entries are created exclusively, and publication
//! can never replace a pre-existing leaf.
use crate::{invalid, scan};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, OsStr},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
};

fn name(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| invalid("invalid destination name"))
}
pub(crate) struct Destination {
    parent: PathBuf,
    leaf: CString,
    pub dir: File,
}
impl Destination {
    pub fn open(path: &Path, repository: Option<&Path>) -> io::Result<Self> {
        let leaf = path
            .file_name()
            .ok_or_else(|| invalid("invalid destination name"))?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let dir = scan::open_abs(&parent, true)?;
        let leaf_c = name(leaf)?;
        // Cheap preflight only; the later OS no-replace rename remains authoritative.
        match stat_at(&dir, &leaf_c) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        if let Some(repo) = repository
            && crate::restore::overlap_or_uncertain(&parent.join(leaf), repo)
        {
            return Err(invalid("destination must be outside the repository"));
        }
        let result = Self {
            parent,
            leaf: leaf_c,
            dir,
        };
        result.verify()?;
        Ok(result)
    }
    fn verify(&self) -> io::Result<()> {
        let live = scan::open_abs(&self.parent, true)?;
        let m = live.metadata()?;
        let pinned = self.dir.metadata()?;
        if (m.dev(), m.ino()) != (pinned.dev(), pinned.ino())
            || scan::mount_id(&live)? != scan::mount_id(&self.dir)?
        {
            return Err(invalid("output directory changed; reselect it"));
        }
        Ok(())
    }
    pub fn publish(&self, stage: &PrivateNode) -> io::Result<()> {
        self.verify()?;
        // A stage must originate from this exact open directory.
        if !std::ptr::eq(stage.parent, &self.dir) || !stage.matches()? {
            return Err(invalid("private output stage changed"));
        }
        rename_noreplace_at(&self.dir, &stage.leaf, &self.dir, &self.leaf)
    }
}

/// Atomically rename `from` (relative to `from_dir`) to `to` (relative to
/// `to_dir`) without replacing an existing destination leaf.
pub(crate) fn rename_noreplace_at(
    from_dir: &File,
    from: &CStr,
    to_dir: &File,
    to: &CStr,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from_dir.as_raw_fd(),
            from.as_ptr(),
            to_dir.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::renameatx_np(
            from_dir.as_raw_fd(),
            from.as_ptr(),
            to_dir.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Atomically rename `from` to `to` without replacing an existing destination leaf.
pub fn rename_noreplace_path(from: &Path, to: &Path) -> io::Result<()> {
    let from = name(from.as_os_str())?;
    let to = name(to.as_os_str())?;
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub(crate) struct PrivateNode<'a> {
    parent: &'a File,
    leaf: CString,
    pub file: File,
    directory: bool,
}
impl<'a> PrivateNode<'a> {
    pub fn new(parent: &'a File, prefix: &str, directory: bool) -> io::Result<Self> {
        let leaf = format!("{prefix}{}", uuid::Uuid::new_v4());
        let n = name(OsStr::new(&leaf))?;
        let file = if directory {
            crate::archive_install::mkdir_at(parent, &leaf)?
        } else {
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    n.as_ptr(),
                    libc::O_RDWR
                        | libc::O_CLOEXEC
                        | libc::O_NOFOLLOW
                        | libc::O_EXCL
                        | libc::O_CREAT,
                    0o600,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            unsafe { File::from_raw_fd(fd) }
        };
        Ok(Self {
            parent,
            leaf: n,
            file,
            directory,
        })
    }
    fn matches(&self) -> io::Result<bool> {
        let m = self.file.metadata()?;
        same_at(self.parent, &self.leaf, (m.dev(), m.ino()))
    }
}
fn stat_at(parent: &File, leaf: &CStr) -> io::Result<libc::stat> {
    let mut s = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            s.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { s.assume_init() })
}
fn same_at(parent: &File, leaf: &CStr, expected: (u64, u64)) -> io::Result<bool> {
    let m = stat_at(parent, leaf)?;
    Ok((m.st_dev as u64, m.st_ino as u64) == expected)
}
fn unlink(parent: &File, leaf: &CStr, directory: bool) {
    unsafe {
        libc::unlinkat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            if directory { libc::AT_REMOVEDIR } else { 0 },
        );
    }
}
impl Drop for PrivateNode<'_> {
    fn drop(&mut self) {
        if self.matches().unwrap_or(false) {
            unlink(self.parent, &self.leaf, self.directory);
        }
    }
}
// Never recursively remove an unknown tree. Only release entries created
// during this materialization, in reverse order, relative to the opened stage.
pub(crate) struct Tree<'a> {
    root: &'a File,
    entries: Vec<(String, (u64, u64), bool)>,
    directories: BTreeMap<String, (u64, u64)>,
    mount: u64,
    committed: bool,
}
impl<'a> Tree<'a> {
    pub fn new(root: &'a File) -> io::Result<Self> {
        Ok(Self {
            root,
            entries: vec![],
            directories: BTreeMap::new(),
            mount: scan::mount_id(root)?,
            committed: false,
        })
    }
    fn parent<'b>(&self, rel: &'b str) -> io::Result<(File, &'b str)> {
        let (prefix, leaf) = rel.rsplit_once('/').unwrap_or(("", rel));
        let mut d = self.root.try_clone()?;
        let mut current = String::new();
        for part in prefix.split('/').filter(|s| !s.is_empty()) {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(part);
            d = scan::openat(&d, part, libc::O_DIRECTORY)?;
            let m = d.metadata()?;
            if self.directories.get(&current) != Some(&(m.dev(), m.ino()))
                || scan::mount_id(&d)? != self.mount
            {
                return Err(invalid("private materialization directory changed"));
            }
        }
        Ok((d, leaf))
    }
    pub fn create(&mut self, rel: String, directory: bool) -> io::Result<File> {
        let (d, leaf) = self.parent(&rel)?;
        let f = if directory {
            crate::archive_install::mkdir_at(&d, leaf)?
        } else {
            crate::archive_install::create_file(&d, leaf)?
        };
        let m = f.metadata()?;
        if directory {
            self.directories.insert(rel.clone(), (m.dev(), m.ino()));
        }
        self.entries.push((rel, (m.dev(), m.ino()), directory));
        Ok(f)
    }
    pub fn sync(&self) -> io::Result<()> {
        for (rel, id, dir) in self.entries.iter().rev() {
            let (p, leaf) = self.parent(rel)?;
            if !same_at(&p, &name(OsStr::new(leaf))?, *id)? {
                return Err(invalid("private materialization changed"));
            }
            if *dir {
                scan::openat(&p, leaf, libc::O_DIRECTORY)?.sync_all()?;
            }
        }
        self.root.sync_all()
    }
    pub fn keep(&mut self) {
        self.committed = true;
    }
}
impl Drop for Tree<'_> {
    fn drop(&mut self) {
        if !self.committed {
            for (rel, id, dir) in self.entries.iter().rev() {
                if let Ok((p, leaf)) = self.parent(rel)
                    && let Ok(leaf) = name(OsStr::new(leaf))
                    && same_at(&p, &leaf, *id).unwrap_or(false)
                {
                    unlink(&p, &leaf, *dir);
                }
            }
        }
    }
}
