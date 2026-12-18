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
        if matches!(name, "." | ".." | ".DS_Store") {
            continue;
        }
        if !safe_component(name) || files.len() >= max {
            return Err(invalid("nonportable name or too many entries"));
        }
        files.push(name.to_owned());
    }
    files.sort();
    Ok(files)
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
    if sources.is_empty() || sources.len() > MAX_LOCATIONS {
        return Err(invalid("invalid number of save locations"));
    }
    let mut entries = vec![];
    let mut count = 0u64;
    let mut roots = BTreeSet::new();
    for src in sources {
        let root = &src.physical;
        if root.parent().is_none() || root.starts_with(repository) || repository.starts_with(root) {
            return Err(invalid("source overlaps repository or filesystem root"));
        }
        let d = open_abs(root, true)?;
        let ident = d.metadata()?;
        if !roots.insert((ident.dev(), ident.ino())) {
            return Err(invalid("duplicate physical directory in set"));
        }
        // Visit depth-first; simultaneous descriptors scale with bounded depth, not fan-out.
        walk(
            &d,
            "",
            &src.location.id,
            &mut entries,
            &mut count,
            observer,
            file,
        )?;
    }
    entries.sort_by(|a, b| (&a.location_id, &a.path).cmp(&(&b.location_id, &b.path)));
    Ok((entries, count))
}
fn walk(
    node: &File,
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
    let m = node.metadata()?;
    let files = entries.len() as u64;
    observer(Progress {
        stage: Stage::Enumerate,
        files,
        bytes: *count,
    })?;
    let (object, size) = if m.is_dir() {
        entries.push(Entry {
            location_id: location.into(),
            path: path.into(),
            object: None,
            size: 0,
        });
        for name in names(node, MAX_ENTRIES - entries.len())? {
            let child = openat(node, &name, libc::O_RDONLY)?;
            walk(
                &child,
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
        return Ok(());
    } else if m.is_file() && m.len() <= MAX_FILE_BYTES {
        let mut reader = node.try_clone()?;
        let h = hash(&mut reader, m.len(), &mut |read| {
            observer(Progress {
                stage: Stage::Hash,
                files,
                bytes: *count + read,
            })
        })?;
        file(&mut reader, &h, m.len(), observer)?;
        if fingerprint(&reader.metadata()?) != fingerprint(&m) {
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
