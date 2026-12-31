//! Staged import for a local game ZIP or an explicitly selected extracted folder.
//! This module never launches a game, updates the app's library, or removes inputs.
pub mod external;
pub mod managed;
mod input;
mod reflink;
pub mod local_removal;
pub mod portable;
mod transaction;

use crate::{folded_path, invalid, portable_relative, scan};
use input::{Fingerprint, MAX_ENTRIES, ZipInput};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
pub use transaction::{
    CommittedInstall, RegistrationTargets, discard_unpublished, recover_pending, recover_transaction,
};
use transaction::{Root, Stage};
use zip::{
    ZipArchive,
    read::{ArchiveOffset, Config, ZipReadOptions},
    result::ZipError,
};

const MAX_UNPACKED: u64 = 128 << 30;
const MAX_FILE: u64 = 48 << 30;
const MAX_PATH_BYTES: usize = 16 << 20;

#[derive(Clone, Copy)]
enum Origin {
    Zip(usize, usize),
    Managed(usize,usize),
    Directory,
}
struct Node {
    path: String,
    size: u64,
    origin: Option<Origin>,
    identity: Option<Fingerprint>,
}
#[derive(Default)]
struct Manifest {
    by_fold: BTreeMap<String, Node>,
    bytes: u64,
    path_bytes: usize,
}
impl Manifest {
    fn insert(
        &mut self,
        path: &str,
        size: u64,
        origin: Option<Origin>,
        identity: Option<Fingerprint>,
    ) -> io::Result<()> {
        if path.is_empty() || !portable_relative(path) || size > MAX_FILE {
            return Err(invalid(
                "archive path or entry size exceeds portable limits",
            ));
        }
        let mut prefix = String::new();
        let components = path.split('/').count();
        let folded = folded_path(path);
        if let Some(previous) = self.by_fold.get(&folded)
            && (previous.path != path || previous.origin.is_some() || origin.is_some())
        {
            return Err(invalid("archive paths collide"));
        }

        for component in path.split('/').take(components - 1) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            let key = folded_path(&prefix);
            if let Some(previous) = self.by_fold.get(&key) {
                if previous.path != prefix || previous.origin.is_some() {
                    return Err(invalid("archive parent paths collide"));
                }
            } else {
                self.insert_one(key, &prefix, 0, None, None)?;
            }
        }
        if !self.by_fold.contains_key(&folded) {
            self.insert_one(folded, path, size, origin, identity)?;
        }
        Ok(())
    }
    fn insert_one(
        &mut self,
        key: String,
        path: &str,
        size: u64,
        origin: Option<Origin>,
        identity: Option<Fingerprint>,
    ) -> io::Result<()> {
        self.bytes = self
            .bytes
            .checked_add(size)
            .filter(|n| *n <= MAX_UNPACKED)
            .ok_or_else(|| invalid("unpacked archive exceeds install size budget"))?;
        self.path_bytes += key.len() + path.len();
        if self.by_fold.len() >= MAX_ENTRIES || self.path_bytes > MAX_PATH_BYTES {
            return Err(invalid("archive entry or path budget exceeded"));
        }
        self.by_fold.insert(
            key,
            Node {
                path: path.into(),
                size,
                origin,
                identity,
            },
        );
        Ok(())
    }
}

fn stopped(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "archive install cancelled",
        ))
    } else {
        Ok(())
    }
}

fn zip_error(e: ZipError) -> io::Error {
    match e {
        ZipError::Io(e) => e,
        ZipError::UnsupportedArchive(_)
        | ZipError::CompressionMethodNotSupported(_)
        | ZipError::InvalidPassword => io::Error::new(
            io::ErrorKind::Unsupported,
            "use the system archive opener for this compression or encryption",
        ),
        _ => invalid("invalid ZIP archive"),
    }
}

/// Explicit fallback known from validated local and central ZIP headers.
#[derive(Debug)]
struct ExternalZipRequired;

impl std::fmt::Display for ExternalZipRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ZIP needs the system archive opener for encryption or compression")
    }
}
impl std::error::Error for ExternalZipRequired {}

pub fn needs_external_zip(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|source| source.is::<ExternalZipRequired>())
}

/// Inspect and stage a conventional unencrypted ZIP, several complementary ZIPs,
/// or complete byte-split .zip.001 sequences. Directory entries may merge but
/// files and aliases never overwrite. The caller always retains all input files.
pub fn prepare_archives(
    archives: &[PathBuf],
    library_root: &Path,
    cancel: &AtomicBool,
) -> io::Result<PreparedInstall> {
    prepare_archives_impl(archives, library_root, None, cancel, &mut StandaloneBudget)
}
pub fn prepare_archives_at(archives: &[PathBuf],library_root:&Path,node:(u64,u64),cancel:&AtomicBool)->io::Result<PreparedInstall>{
    prepare_archives_at_with_budget(archives, library_root, node, cancel, &mut StandaloneBudget)
}
pub fn prepare_archives_at_with_budget(
    archives: &[PathBuf],
    library_root: &Path,
    node: (u64, u64),
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
) -> io::Result<PreparedInstall> {
    prepare_archives_impl(archives, library_root, Some(node), cancel, budget)
}
fn prepare_archives_impl(
    archives: &[PathBuf],
    library_root: &Path,
    node: Option<(u64, u64)>,
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
) -> io::Result<PreparedInstall> {
    stopped(cancel)?;
    let mut groups = Vec::new();
    let mut manifest = Manifest::default();
    let mut entry_count = 0;
    let mut central_budget = input::MAX_CENTRAL_BYTES;
    let mut external_required = false;
    for mut input in input::open_inputs(archives)? {
        stopped(cancel)?;
        let (count, central, bytes) = input::directory(&mut input)?;
        central_budget = central_budget
            .checked_sub(bytes)
            .ok_or_else(|| invalid("combined ZIP directory size limit exceeded"))?;
        entry_count += count;
        if entry_count > MAX_ENTRIES {
            return Err(invalid("combined ZIP entry limit exceeded"));
        }
        let mut zip = ZipArchive::with_config(
            Config {
                archive_offset: ArchiveOffset::Known(0),
            },
            BufReader::new(input),
        )
        .map_err(zip_error)?;
        if zip.len() != count || zip.central_directory_start() != central {
            return Err(invalid(
                "ZIP central directory is ambiguous or contains duplicates",
            ));
        }
        let mut group_needs_external = false;
        let group = groups.len();
        for index in 0..count {
            stopped(cancel)?;
            let info = zip.by_index_data(index).map_err(zip_error)?;
            group_needs_external |= info.encrypted()
                || !matches!(
                    info.compression(),
                    zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
                );
            let directory = info.is_dir();
            let kind = info.unix_mode().map(|m| m & 0o170000);
            let expected_kind = if directory { 0o040000 } else { 0o100000 };
            if info.is_symlink()
                || kind.is_some_and(|k| k != 0 && k != expected_kind)
                || (directory && info.size() != 0)
            {
                return Err(invalid("archive includes a non-regular entry"));
            }
            let name = info.name().map_err(zip_error)?;
            let name = if directory {
                name.strip_suffix('/').unwrap_or(&name)
            } else {
                &name
            };
            manifest.insert(
                name,
                info.size(),
                (!directory).then_some(Origin::Zip(group, index)),
                None,
            )?;
        }
        if group_needs_external {
            stopped(cancel)?;
            zip.validate_header_consistency().map_err(zip_error)?;
            external_required = true;
        }
        groups.push(zip);
    }
    if external_required {
        stopped(cancel)?;
        for input in groups {
            input.into_inner().into_inner().verify_unchanged()?;
        }
        return Err(io::Error::new(io::ErrorKind::Unsupported, ExternalZipRequired));
    }
    let install = extract(manifest, Root::open_expected(library_root, node)?, cancel, budget, |node, out| {
        let Some(Origin::Zip(group, index)) = node.origin else {
            return Err(invalid("invalid ZIP source"));
        };
        let mut f = zip_at(&mut groups[group], index)?;
        copy_exact(&mut f, out, node.size, cancel)
    })?;
    for input in groups {
        input.into_inner().into_inner().verify_unchanged()?;
    }
    Ok(install)
}

fn zip_at(
    zip: &mut ZipArchive<BufReader<ZipInput>>,
    index: usize,
) -> io::Result<zip::read::ZipFile<'_, BufReader<ZipInput>>> {
    zip.by_index_with_options(
        index,
        ZipReadOptions::new().enforce_header_consistency(true),
    )
    .map_err(zip_error)
}

/// Copy a folder after the user extracted it externally and explicitly selected it.
/// Reject links, special files, mounted descendants, and aliases. This operation
/// never removes or modifies source data, nor imports a parent/child of the library.
pub fn prepare_directory(
    extracted_root: &Path,
    library_root: &Path,
    cancel: &AtomicBool,
) -> io::Result<PreparedInstall> {
    prepare_directory_impl(extracted_root, library_root, None, cancel, None, &mut StandaloneBudget)
}
pub fn prepare_directory_at(extracted_root: &Path,library_root:&Path,node:(u64,u64),cancel:&AtomicBool)->io::Result<PreparedInstall>{
    prepare_directory_at_with_budget(extracted_root, library_root, node, cancel, &mut StandaloneBudget)
}
pub fn prepare_directory_at_with_budget(
    extracted_root: &Path,
    library_root: &Path,
    node: (u64, u64),
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
) -> io::Result<PreparedInstall> {
    prepare_directory_impl(extracted_root, library_root, Some(node), cancel, None, budget)
}
fn prepare_directory_impl(
    extracted_root: &Path,
    library_root: &Path,
    node: Option<(u64, u64)>,
    cancel: &AtomicBool,
    exclude_root: Option<&std::collections::BTreeSet<String>>,
    budget: &mut impl StagingBudget,
) -> io::Result<PreparedInstall> {
    stopped(cancel)?;
    let root = Root::open_expected(library_root,node)?;
    if fs::symlink_metadata(extracted_root)?
        .file_type()
        .is_symlink()
    {
        return Err(invalid("extracted root cannot be a symbolic link"));
    }
    let source = Root::open(extracted_root)?;
    if source.path.starts_with(&root.path) || root.path.starts_with(&source.path) {
        return Err(invalid("extracted directory and library overlap"));
    }
    let mut manifest = Manifest::default();
    scan_directory(&source, &source.fd, "", &mut manifest, cancel,exclude_root)?;
    let install = stage_entries(manifest, root, cancel, budget, true, |node, stage, parent, leaf, clone_only| {
        let mut src = open_relative(&source.fd, &node.path)?;
        let before = src.metadata()?;
        if !before.is_file()
            || before.nlink() != 1
            || scan::mount_id(&src)? != source.mount
            || node.identity.as_ref() != Some(&Fingerprint::from(&before))
        {
            return Err(invalid("extracted source changed"));
        }
        let (mut out, cloned) = reflink::create(&src, parent, leaf)?;
        let result = if cloned {
            out.sync_all().and_then(|()| {
                stream_exact(&mut out, &mut io::sink(), node.size, cancel)
            })
        } else if clone_only && node.size != 0 {
            Err(staged_space_full())
        } else {
            copy_exact(&mut src, &mut out, node.size, cancel)
        };
        stage.track_payload(&node.path, &out, result)?;
        if out.metadata()?.len() != node.size {
            return Err(invalid("staged file size changed"));
        }
        if Fingerprint::from(&before) != Fingerprint::from(&src.metadata()?) {
            return Err(invalid("extracted source changed"));
        }
        Ok(())
    })?;
    source.verify()?;
    Ok(install)
}

fn scan_directory(
    source: &Root,
    fd: &File,
    prefix: &str,
    manifest: &mut Manifest,
    cancel: &AtomicBool,
    exclude_root:Option<&std::collections::BTreeSet<String>>,
) -> io::Result<()> {
    stopped(cancel)?;
    let pin = fd.metadata()?;
    for name in scan::names_native(fd, MAX_ENTRIES)? {
        stopped(cancel)?;
        if prefix.is_empty() && exclude_root.is_some_and(|names|names.contains(&folded_path(&name))){continue;}
        if !crate::safe_component(&name) {
            return Err(invalid("nonportable extracted path"));
        }
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let item = scan::openat(fd, &name, libc::O_RDONLY)?;
        let meta = item.metadata()?;
        if scan::mount_id(&item)? != source.mount {
            return Err(invalid("extracted folder crosses a mount"));
        }
        if meta.is_dir() {
            manifest.insert(&key, 0, None, None)?;
            scan_directory(source, &item, &key, manifest, cancel,None)?;
        } else if meta.is_file() && meta.nlink() == 1 {
            manifest.insert(
                &key,
                meta.len(),
                Some(Origin::Directory),
                Some((&meta).into()),
            )?;
        } else {
            return Err(invalid("extracted folder contains a link or special file"));
        }
    }
    if Fingerprint::from(&pin) != Fingerprint::from(&fd.metadata()?) {
        return Err(invalid("extracted directory changed during scan"));
    }
    Ok(())
}

pub(crate) fn open_relative(dir: &File, relative: &str) -> io::Result<File> {
    if relative.is_empty() || !portable_relative(relative) {
        return Err(invalid("invalid installed path"));
    }
    let mut at = dir.try_clone()?;
    let mut components = relative.split('/').peekable();
    while let Some(part) = components.next() {
        let mut flags = libc::O_RDONLY;
        if components.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        at = scan::openat(&at, part, flags)?;
        if scan::mount_id(&at)? != scan::mount_id(dir)? {
            return Err(invalid("installed file crosses a mount"));
        }
    }
    Ok(at)
}

pub(crate) fn mkdir_at(parent: &File, name: &str) -> io::Result<File> {
    let name_c = CString::new(name).map_err(|_| invalid("NUL in archive path"))?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name_c.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    scan::openat(parent, name, libc::O_DIRECTORY)
}
pub(crate) fn create_file(parent: &File, name: &str) -> io::Result<File> {
    create_new_file(parent, name, libc::O_WRONLY)
}

fn create_new_file(parent: &File, name: &str, access: i32) -> io::Result<File> {
    let name = CString::new(name).map_err(|_| invalid("NUL in archive path"))?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            access | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn parent_of<'a>(base: &File, path: &'a str) -> io::Result<(File, &'a str)> {
    if let Some((parent, leaf)) = path.rsplit_once('/') {
        Ok((open_relative(base, parent)?, leaf))
    } else {
        Ok((base.try_clone()?, path))
    }
}

fn copy_exact(
    input: &mut impl Read,
    out: &mut File,
    declared: u64,
    cancel: &AtomicBool,
) -> io::Result<[u8; 32]> {
    let digest = stream_exact(input, out, declared, cancel)?;
    out.sync_all()?;
    Ok(digest)
}

fn stream_exact(
    input: &mut impl Read,
    out: &mut impl Write,
    declared: u64,
    cancel: &AtomicBool,
) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buf = [0u8; 65536];
    loop {
        stopped(cancel)?;
        let got = input.read(&mut buf)?;
        if got == 0 {
            break;
        }
        bytes += got as u64;
        if bytes > declared {
            return Err(invalid("expanded bytes exceed entry size"));
        }
        out.write_all(&buf[..got])?;
        hash.update(&buf[..got]);
    }
    if bytes != declared {
        return Err(invalid("expanded bytes do not match declared size"));
    }
    Ok(hash.finalize().into())
}

/// Receives a checked payload size from the same validated manifest used for
/// writing, and a free-space probe on the exact, pinned destination descriptor.
/// Implementations may hold a reservation until the staging operation returns.
/// The probe is local and may be called while holding an admission lock.
pub trait StagingBudget {
    fn reserve(
        &mut self,
        device: u64,
        payload: u64,
        overhead: u64,
        available: &mut dyn FnMut() -> io::Result<u64>,
    ) -> io::Result<()>;

    /// One bounded file may be writing while another admitted operation probes.
    fn begin_file(&mut self, _bytes: u64) -> io::Result<()> {
        Ok(())
    }

    /// Called only after the matching verified file is complete and synced.
    fn finish_file(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct StandaloneBudget;

fn staged_space_full() -> io::Error {
    io::Error::new(io::ErrorKind::StorageFull, "insufficient space for staged game install")
}

impl StagingBudget for StandaloneBudget {
    fn reserve(
        &mut self,
        _device: u64,
        payload: u64,
        overhead: u64,
        available: &mut dyn FnMut() -> io::Result<u64>,
    ) -> io::Result<()> {
        let required = payload.checked_add(overhead)
            .and_then(|n| n.checked_add(16 << 20))
            .ok_or_else(staged_space_full)?;
        if available()? < required {
            return Err(staged_space_full());
        }
        Ok(())
    }
}

fn stat_space(root: &Root) -> io::Result<libc::statvfs> {
    let mut data = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(root.fd.as_raw_fd(), data.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { data.assume_init() })
}

fn preflight(
    root: &Root,
    payload: u64,
    nodes: usize,
    budget: &mut impl StagingBudget,
    can_clone: bool,
) -> io::Result<bool> {
    // Keep the existing block/metadata cushion per entry, including the stage
    // root and any directories created by the operation itself.
    let unit = u128::from(stat_space(root)?.f_frsize).max(8192);
    let overhead = unit.checked_mul(nodes as u128)
        .and_then(|v| u64::try_from(v).ok())
        .ok_or_else(staged_space_full)?;
    let device = root.fd.metadata()?.dev();
    let mut available_bytes = || {
        let stat = stat_space(root)?;
        let available = u128::from(stat.f_bavail) * u128::from(stat.f_frsize);
        Ok(u64::try_from(available).unwrap_or(u64::MAX))
    };
    match budget.reserve(device, payload, overhead, &mut available_bytes) {
        Ok(()) => Ok(false),
        // The metadata reservation must still fit beside concurrent transfers.
        // No streaming fallback is allowed under this reduced reservation.
        Err(e) if can_clone && payload != 0 && e.kind() == io::ErrorKind::StorageFull => {
            budget.reserve(device, 0, overhead, &mut available_bytes)?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

fn extract(
    manifest: Manifest,
    root: Root,
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
    mut read: impl FnMut(&Node, &mut File) -> io::Result<[u8; 32]>,
) -> io::Result<PreparedInstall> {
    stage_entries(manifest, root, cancel, budget, false, |node, stage, parent, leaf, _| {
        let mut file = create_file(parent, leaf)?;
        let result = read(node, &mut file);
        stage.track_payload(&node.path, &file, result)
    })
}

#[derive(Debug)]
struct NoEntrypoint;

impl std::fmt::Display for NoEntrypoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no usable Windows .exe entrypoint")
    }
}

impl std::error::Error for NoEntrypoint {}

fn stage_entries(
    manifest: Manifest,
    root: Root,
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
    can_clone: bool,
    mut write_entry: impl FnMut(&Node, &mut Stage, &File, &str, bool) -> io::Result<()>,
) -> io::Result<PreparedInstall> {
    stopped(cancel)?;
    if !manifest
        .by_fold
        .values()
        .any(|n| n.origin.is_some() && is_exe_name(Path::new(&n.path)))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NoEntrypoint));
    }
    let clone_only = preflight(&root, manifest.bytes, manifest.by_fold.len() + 1, budget, can_clone)?;
    stopped(cancel)?;
    let mut stage = Stage::new(root)?;
    let mut entrypoints = Vec::new();
    // Managed solid archives emit files in archive index order. Create
    // directories first (stable lexicographic order), then stream those files.
    let managed=manifest.by_fold.values().any(|n|matches!(n.origin,Some(Origin::Managed(_, _))));
    let ordered=managed.then(||{
        let mut nodes:Vec<_>=manifest.by_fold.values().collect();
        nodes.sort_by_key(|n|match n.origin{Some(Origin::Managed(g,i))=>(1,g,i),_=>(0,0,0)});
        nodes
    });
    let nodes:Box<dyn Iterator<Item=&Node>+'_>=match ordered.as_ref(){
        Some(v)=>Box::new(v.iter().copied()),None=>Box::new(manifest.by_fold.values()),
    };
    for node in nodes {
        stopped(cancel)?;
        let (parent, leaf) = parent_of(&stage.fd, &node.path)?;
        if node.origin.is_some() {
            budget.begin_file(if clone_only { 0 } else { node.size })?;
            write_entry(node, &mut stage, &parent, leaf, clone_only)?;
            budget.finish_file()?;
            let path = Path::new(&node.path);
            if is_exe_name(path) && valid_entrypoint(&stage.fd, &node.path)? {
                entrypoints.push(path.into());
            }
        } else {
            let dir = mkdir_at(&parent, leaf)?;
            stage.track(&node.path, &dir)?;
        }
    }
    for node in manifest
        .by_fold
        .values()
        .rev()
        .filter(|n| n.origin.is_none())
    {
        stopped(cancel)?;
        open_relative(&stage.fd, &node.path)?.sync_all()?;
    }
    stage.fd.sync_all()?;
    stage.verify()?;
    if entrypoints.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NoEntrypoint));
    }
    entrypoints.sort_by_key(|p: &PathBuf| entrypoint_sort_key(p.as_path()));
    Ok(PreparedInstall { stage, entrypoints })
}

fn entrypoint_sort_key(path: &Path) -> (u8, u8, usize, String) {
    const AUX_DIR_KEYWORDS: &[&str] = &[
        "备份", "补丁", "修正", "升级", "更新", "特典", "攻略", "原版",
        "バックアップ", "パッチ", "アップデート",
        "backup", "patch", "update", "crack", "original", "extras", "bonus",
        "redist", "directx", "vcredist", "support", "tools", "manual", "soundtrack", "ost",
    ];
    const AUX_EXE_PREFIXES: &[&str] = &[
        "unins", "uninstall", "setup", "install", "delfile", "delete",
        "config", "crash", "report", "update", "patch", "vcredist",
        "dxsetup", "dotnet", "register", "activate", "readme", "manual",
    ];
    const AUX_EXE_KEYWORDS: &[&str] = &[
        "アップデート", "パッチ", "アンインストール", "卸载", "补丁", "更新", "修复",
    ];

    let parent_components: Vec<String> = path
        .parent()
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .filter(|s| !s.is_empty() && s != ".")
                .collect()
        })
        .unwrap_or_default();
    let aux_dir = u8::from(
        parent_components
            .iter()
            .any(|seg| AUX_DIR_KEYWORDS.iter().any(|kw| seg.contains(kw))),
    );
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let aux_name = u8::from(
        AUX_EXE_PREFIXES.iter().any(|p| stem.starts_with(p))
            || AUX_EXE_KEYWORDS.iter().any(|kw| stem.contains(kw)),
    );
    (
        aux_dir,
        aux_name,
        parent_components.len(),
        path.to_string_lossy().to_lowercase(),
    )
}

fn is_exe_name(p: &Path) -> bool {
    p.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("exe"))
}
pub(crate) fn valid_entrypoint(dir: &File, path: &str) -> io::Result<bool> {
    if !is_exe_name(Path::new(path)) {
        return Ok(false);
    }
    let mut entry = open_relative(dir, path)?;
    if !entry.metadata()?.is_file() || entry.metadata()?.len() < 2 {
        return Ok(false);
    }
    let mut sig = [0; 2];
    entry.read_exact(&mut sig)?;
    Ok(sig == *b"MZ")
}

/// Private staging tree; dropping it abandons extraction without touching inputs.
pub struct PreparedInstall {
    stage: Stage,
    entrypoints: Vec<PathBuf>,
}
impl PreparedInstall {
    pub fn entrypoints(&self) -> &[PathBuf] {
        &self.entrypoints
    }
    pub fn transaction_id(&self) -> uuid::Uuid {
        self.stage.transaction_id()
    }
    pub fn revalidate_library(&self,path:&Path,node:(u64,u64))->io::Result<()> {
        self.stage.verify_root(path,node)
    }
    pub fn is_unpublished(&self) -> bool {
        self.stage.verify().is_ok()
    }
    pub fn registration_proof(&self, selected: &Path) -> io::Result<String> {
        if !self
            .entrypoints
            .iter()
            .any(|p| p.as_os_str() == selected.as_os_str())
        {
            return Err(invalid("unreviewed entrypoint"));
        }
        self.stage.proof(
            selected
                .to_str()
                .ok_or_else(|| invalid("invalid entrypoint"))?,
        )
    }
    /// Publish a new directory. The app must durably register the entry before
    /// calling finish_registration. This operation never executes the entry.
    pub fn commit(
        self,
        destination_leaf: &str,
        selected_entry: &Path,
    ) -> io::Result<CommittedInstall> {
        self.try_commit(destination_leaf, selected_entry)
    }
    /// Like commit, but preserve the reviewed staging bytes on a name collision.
    pub fn try_commit(
        &self,
        destination_leaf: &str,
        selected_entry: &Path,
    ) -> io::Result<CommittedInstall> {
        if !self
            .entrypoints
            .iter()
            .any(|p| p.as_os_str() == selected_entry.as_os_str())
        {
            return Err(invalid("entrypoint was not reviewed"));
        }
        let entry = selected_entry
            .to_str()
            .ok_or_else(|| invalid("invalid entrypoint"))?;
        self.stage.commit(destination_leaf, entry)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sort_tests {
    use super::entrypoint_sort_key;
    use std::path::PathBuf;

    #[test]
    fn root_game_exe_ranks_above_backup_subfolders_and_utilities() {
        let mut paths = vec![
            PathBuf::from("官方修正补丁备份/ver1.0.1/sample_game_アップデート_1.0.1.exe"),
            PathBuf::from("汉化补丁备份/全年龄版/sample_game_chs.exe"),
            PathBuf::from("unins000.exe"),
            PathBuf::from("delfile.exe"),
            PathBuf::from("sample_game_chs.exe"),
            PathBuf::from("sample_game.exe"),
        ];
        paths.sort_by_key(|p| entrypoint_sort_key(p.as_path()));
        let ordered: Vec<&str> = paths.iter().map(|p| p.to_str().unwrap()).collect();
        assert_eq!(ordered[0], "sample_game.exe");
        assert_eq!(ordered[1], "sample_game_chs.exe");
        assert_eq!(ordered[2], "delfile.exe");
        assert_eq!(ordered[3], "unins000.exe");
        assert_eq!(ordered[4], "汉化补丁备份/全年龄版/sample_game_chs.exe");
        assert_eq!(
            ordered[5],
            "官方修正补丁备份/ver1.0.1/sample_game_アップデート_1.0.1.exe"
        );
    }
}
