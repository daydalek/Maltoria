//! Ownership of a completed cloud install. Paths and imported metadata alone
//! are never enough to authorize moving anything.
use crate::{invalid, portable_relative, safe_component};
use serde::{Deserialize, Serialize};
use std::{io, path::{Path, PathBuf}};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallOwnership {
    pub(super) version: u32,
    pub(super) work: Uuid,
    pub(super) transaction: Uuid,
    pub(super) entry_id: String,
    pub(super) container: PathBuf,
    pub(super) library: PathBuf,
    pub(super) directory: PathBuf,
    pub(super) executable: PathBuf,
    pub(super) container_node: (u64, u64),
    pub(super) library_node: (u64, u64),
    pub(super) game_node: (u64, u64),
    pub(super) executable_node: (u64, u64),
    pub(super) proof: String,
}

impl InstallOwnership {
    pub fn work(&self) -> Uuid { self.work }
    pub fn transaction(&self) -> Uuid { self.transaction }
    pub fn entry_id(&self) -> &str { &self.entry_id }
    pub fn container(&self) -> &Path { &self.container }
    pub fn library(&self) -> &Path { &self.library }
    pub fn owned_directory(&self) -> &Path { &self.directory }
    pub fn executable(&self) -> &Path { &self.executable }
    pub fn game_node(&self) -> (u64, u64) { self.game_node }
    pub fn proof(&self) -> &str { &self.proof }

    /// A missing volume (or inaccessible parent) must not retire an install.
    pub fn vacant(&self) -> io::Result<bool> {
        self.validate()?;
        let container = Root::open_expected(&self.container, Some(self.container_node))?;
        let library = Root::open_expected(&self.library, Some(self.library_node))?;
        Ok(absent(&container.fd, MARKER)? && absent(&library.fd, game_leaf(self)?)?
            && terminal_status(self)?.is_none())
    }

    pub fn same_install_root(&self, container: (u64,u64), library: (u64,u64)) -> bool {
        self.container_node == container && self.library_node == library
    }

    /// Syntax checks on a private local record, before opening any named path.
    pub fn validate(&self) -> io::Result<()> {
        if self.version != 1 || self.work.get_version_num() != 4
            || self.transaction.get_version_num() != 4
            || [&self.container, &self.library, &self.directory, &self.executable]
                .into_iter().any(|path| !path.is_absolute())
            || self.directory.parent() != Some(self.library.as_path())
            || self.directory.file_name().and_then(|name| name.to_str())
                .is_none_or(|name| !safe_component(name) || name.starts_with('.'))
            || self.executable.strip_prefix(&self.directory).ok()
                .and_then(Path::to_str).is_none_or(|name| !portable_relative(name))
            || self.executable.extension().and_then(|e| e.to_str())
                .is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
            || self.entry_id.len() > 16_384 || self.entry_id.chars().any(char::is_control)
            || !self.entry_id.starts_with("folder:")
            || self.proof.len() != 64 || !self.proof.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid local cloud install ownership"));
        }
        Ok(())
    }
}

use super::{create_file, mkdir_at, open_relative, transaction::Root};
use crate::scan;
use std::{
    ffi::CString,
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};

pub(crate) const PENDING_MARKER: &str = ".maltoria-archive-removal-pending";
use PENDING_MARKER as MARKER;
const SAVE_MARKER: &str = ".maltoria-restore-pending";
const RECOVERY: &str = ".maltoria-archive-recovery-";
const JOURNAL: &str = "pending.json";
const RECOVERED: &str = "Recovered game";
const TERMINAL: &str = ".maltoria-archive-removed-";
const MAX_RECORD: u64 = 128 << 10;

/// Complete current list of other claims: other game roots, pinned save
/// directories, repository/cache paths, and application-managed storage.
#[derive(Default)]
pub struct Protection {
    pub protected: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u32,
    attempt: Uuid,
    owner: InstallOwnership,
    recovery_node: (u64, u64),
}

struct Held {
    container: Root,
    library: Root,
}

impl Held {
    fn open(owner: &InstallOwnership) -> io::Result<Self> {
        owner.validate()?;
        let container = Root::open_expected(&owner.container, Some(owner.container_node))?;
        let library = Root::open_expected(&owner.library, Some(owner.library_node))?;
        lock(&container.fd)?;
        if owner.container_node != owner.library_node { lock(&library.fd)?; }
        let held = Self { container, library };
        held.verify()?;
        Ok(held)
    }

    fn verify(&self) -> io::Result<()> {
        self.container.verify()?;
        self.library.verify()?;
        if !absent(&self.container.fd, SAVE_MARKER)? {
            return Err(invalid("recover the pending save restore first"));
        }
        Ok(())
    }

    fn current_game(&self, owner: &InstallOwnership, protection: &Protection) -> io::Result<File> {
        self.verify()?;
        validate_policy(owner, protection)?;
        let game = self.game_at(&self.library.fd, game_leaf(owner)?, owner)?;
        inspect_contents(&game, self.library.mount, 0, &mut 0)?;
        Ok(game)
    }

    fn game_at(&self, parent: &File, leaf: &str, owner: &InstallOwnership) -> io::Result<File> {
        verified_game_at(parent, leaf, owner, self.library.mount)
    }
}

fn verified_game_at(parent: &File, leaf: &str, owner: &InstallOwnership, mount: u64) -> io::Result<File> {
    let game = scan::openat(parent, leaf, libc::O_DIRECTORY)?;
    require_node(&game, owner.game_node, mount)?;
    let file = open_relative(&game, entry_leaf(owner)?)?;
    require_node(&file, owner.executable_node, mount)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(invalid("owned executable has changed"));
    }
    Ok(game)
}

fn lock(file: &File) -> io::Result<()> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn leaf(name: &Path) -> io::Result<&str> {
    name.file_name().and_then(|name| name.to_str()).ok_or_else(|| invalid("invalid recovery path"))
}
fn game_leaf(owner: &InstallOwnership) -> io::Result<&str> { leaf(&owner.directory) }
fn entry_leaf(owner: &InstallOwnership) -> io::Result<&str> {
    owner.executable.strip_prefix(&owner.directory).ok().and_then(Path::to_str)
        .ok_or_else(|| invalid("invalid owned executable"))
}
fn node(file: &File) -> io::Result<(u64, u64)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}
fn require_node(file: &File, expected: (u64, u64), mount: u64) -> io::Result<()> {
    if node(file)? != expected || scan::mount_id(file)? != mount {
        return Err(invalid("approved removal directory identity changed"));
    }
    Ok(())
}
fn name(value: &str) -> io::Result<CString> {
    CString::new(value).map_err(|_| invalid("invalid removal filename"))
}
fn absent(dir: &File, value: &str) -> io::Result<bool> {
    let value = name(value)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstatat(dir.as_raw_fd(), value.as_ptr(), stat.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) } == 0 {
        return Ok(false);
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::NotFound { Ok(true) } else { Err(e) }
}
fn inspect_contents(dir: &File, mount: u64, depth: usize, count: &mut usize) -> io::Result<()> {
    if depth > 128 { return Err(invalid("removal directory is too deeply nested")); }
    for child in scan::names_native(dir, super::MAX_ENTRIES)? {
        *count += 1;
        if *count > super::MAX_ENTRIES { return Err(invalid("removal contents exceed verification limit")); }
        let child = scan::openat(dir, &child, libc::O_RDONLY)?;
        let m = child.metadata()?;
        if scan::mount_id(&child)? != mount {
            return Err(invalid("removal directory contains a mounted path"));
        }
        if m.is_dir() {
            inspect_contents(&child, mount, depth + 1, count)?;
        } else if !m.is_file() || m.nlink() != 1 {
            return Err(invalid("removal directory contains an unmanaged file"));
        }
    }
    Ok(())
}

fn validate_policy(owner: &InstallOwnership, protection: &Protection) -> io::Result<()> {
    crate::restore::check_host_target(&owner.directory)?;
    if owner.directory.components().count() < 4
        || owner.container.starts_with(&owner.directory)
        || owner.library.starts_with(&owner.directory)
        || owner.directory.components().any(|part| {
            matches!(part.as_os_str().to_str().map(crate::folded_path).as_deref(),
                Some("downloads" | "cloudstorage" | "mobile documents" | "dosdevices"))
        })
    {
        return Err(invalid("installed game path is inside a protected location"));
    }
    if let Ok(relative) = owner.directory.strip_prefix(&owner.container) {
        let target = crate::folded_path(relative.to_str().ok_or_else(|| invalid("invalid game path"))?);
        for protected in ["drive_c", "drive_c/windows", "drive_c/users", "drive_c/program files",
            "drive_c/program files (x86)"] {
            if target == protected
                || (matches!(protected, "drive_c/windows" | "drive_c/users")
                    && target.strip_prefix(protected).is_some_and(|suffix| suffix.starts_with('/')))
            {
                return Err(invalid("cannot move a shared container folder"));
            }
        }
    }
    for path in &protection.protected {
        if !path.is_absolute() || crate::restore::overlap_or_uncertain(path, &owner.directory) {
            return Err(invalid("installed game intersects another recorded owner or protected data"));
        }
    }
    Ok(())
}

fn write_new(dir: &File, name: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_RECORD { return Err(invalid("oversized local removal journal")); }
    let mut f = create_file(dir, name)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    dir.sync_all()
}
fn read<T: serde::de::DeserializeOwned>(dir: &File, name: &str, mount: u64) -> io::Result<T> {
    let file = scan::openat(dir, name, libc::O_RDONLY)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.len() > MAX_RECORD || scan::mount_id(&file)? != mount {
        return Err(invalid("invalid local removal journal"));
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    file.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD { return Err(invalid("oversized local removal journal")); }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn exclusive_move(from: &File, source: &str, to: &File, target: &str) -> io::Result<()> {
    let source = name(source)?;
    let target = name(target)?;
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::syscall(libc::SYS_renameat2, from.as_raw_fd(), source.as_ptr(),
            to.as_raw_fd(), target.as_ptr(), libc::RENAME_NOREPLACE)
    };
    #[cfg(target_os = "macos")]
    let status = unsafe {
        libc::renameatx_np(from.as_raw_fd(), source.as_ptr(), to.as_raw_fd(),
            target.as_ptr(), libc::RENAME_EXCL)
    };
    if status != 0 { return Err(io::Error::last_os_error()); }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingRemoval {
    /// Exact installed directory staged for an acknowledgement retry.
    Staged { attempt: Uuid, path: PathBuf },
    /// Exact installed directory still in place; only the marker may be cleared.
    Unmoved { attempt: Uuid },
}

impl PendingRemoval {
    pub fn attempt(&self) -> Uuid {
        match *self {
            Self::Staged { attempt, .. } | Self::Unmoved { attempt } => attempt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRemoval {
    pub attempt: Uuid,
    pub path: PathBuf,
}

fn terminal_name(owner: &InstallOwnership) -> String { format!("{TERMINAL}{}.json", owner.transaction) }

/// Verify the original installed directory for a non-executing native
/// reveal. This is read-only and never acquires removal authority.
pub fn installed_location(owner: &InstallOwnership) -> io::Result<PathBuf> {
    owner.validate()?;
    let container = Root::open_expected(&owner.container, Some(owner.container_node))?;
    let library = Root::open_expected(&owner.library, Some(owner.library_node))?;
    verified_game_at(&library.fd, game_leaf(owner)?, owner, library.mount)?;
    container.verify()?;
    library.verify()?;
    verified_game_at(&library.fd, game_leaf(owner)?, owner, library.mount)?;
    Ok(owner.directory.clone())
}

/// Verify the original installed directory for read-only display/cover lookup
/// without requiring the executable inode to remain unchanged across normal
/// game patches or updates. Never grants removal authority.
pub fn installed_directory(owner: &InstallOwnership) -> io::Result<PathBuf> {
    owner.validate()?;
    let container = Root::open_expected(&owner.container, Some(owner.container_node))?;
    let library = Root::open_expected(&owner.library, Some(owner.library_node))?;
    let verify_dir = || -> io::Result<()> {
        let game = scan::openat(&library.fd, game_leaf(owner)?, libc::O_DIRECTORY)?;
        require_node(&game, owner.game_node, library.mount)?;
        let file = open_relative(&game, entry_leaf(owner)?)?;
        if scan::mount_id(&file)? != library.mount {
            return Err(invalid("owned executable crosses mount"));
        }
        let m = file.metadata()?;
        if !m.is_file() || m.nlink() != 1 {
            return Err(invalid("owned executable has changed"));
        }
        Ok(())
    };
    verify_dir()?;
    container.verify()?;
    library.verify()?;
    verify_dir()?;
    Ok(owner.directory.clone())
}

/// Discover the retained recovery separately from whatever catalogue entry,
/// active ownership or pending launch marker may still exist.
pub fn terminal_status(owner: &InstallOwnership) -> io::Result<Option<TerminalRemoval>> {
    owner.validate()?;
    let library = Root::open_expected(&owner.library, Some(owner.library_node))?;
    let journal: Journal = match read(&library.fd, &terminal_name(owner), library.mount) {
        Ok(journal) => journal,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if journal.owner != *owner || journal.version != 1 || journal.attempt.get_version_num() != 4 {
        return Err(invalid("invalid terminal removal identity"));
    }
    let recovery_leaf = format!("{RECOVERY}{}", journal.attempt);
    let recovery = scan::openat(&library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
    require_node(&recovery, journal.recovery_node, library.mount)?;
    if read::<Journal>(&recovery, JOURNAL, library.mount)? != journal
        || read::<Uuid>(&recovery, "removed.json", library.mount)? != journal.attempt
        || !absent(&recovery, "rolled-back.json")?
    {
        return Err(invalid("terminal removal receipt changed"));
    }
    verified_game_at(&recovery, RECOVERED, owner, library.mount)?;
    library.verify()?;
    let live = scan::openat(&library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
    require_node(&live, journal.recovery_node, library.mount)?;
    Ok(Some(TerminalRemoval {
        attempt: journal.attempt,
        path: owner.library.join(recovery_leaf).join(RECOVERED),
    }))
}

/// Read-only discovery may be called after the original game card has gone.
/// The app still needs explicit approval, then reopens the same operation to
/// take action; these path/identity observations are no lasting authority.
pub fn pending_status(owner: &InstallOwnership) -> io::Result<Option<PendingRemoval>> {
    owner.validate()?;
    // Do not take an exclusive launch lock on an unrelated owner without a marker.
    let container = Root::open_expected(&owner.container, Some(owner.container_node))?;
    if absent(&container.fd, MARKER)? { return Ok(None); }
    drop(container);

    let held = Held::open(owner)?;
    let journal: Journal = match read(&held.container.fd, MARKER, held.container.mount) {
        Ok(journal) => journal,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if journal.owner != *owner { return Ok(None); }
    if journal.version != 1 || journal.attempt.get_version_num() != 4 {
        return Err(invalid("invalid pending removal identity"));
    }
    let recovery_leaf = format!("{RECOVERY}{}", journal.attempt);
    let recovery = scan::openat(&held.library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
    require_node(&recovery, journal.recovery_node, held.library.mount)?;
    if read::<Journal>(&recovery, JOURNAL, held.library.mount)? != journal {
        return Err(invalid("local removal journal changed"));
    }

    let old_absent = absent(&held.library.fd, game_leaf(owner)?)?;
    let recovered_absent = absent(&recovery, RECOVERED)?;
    match (old_absent, recovered_absent) {
        (true, false) => {
            held.game_at(&recovery, RECOVERED, owner)?;
            if !absent(&recovery, "rolled-back.json")? {
                return Err(invalid("staged removal has a conflicting rollback receipt"));
            }
            Ok(Some(PendingRemoval::Staged {
                attempt: journal.attempt,
                path: owner.library.join(recovery_leaf).join(RECOVERED),
            }))
        }
        (false, true) => {
            held.game_at(&held.library.fd, game_leaf(owner)?, owner)?;
            if !absent(&recovery, "removed.json")? {
                return Err(invalid("unmoved removal has a conflicting commit receipt"));
            }
            Ok(Some(PendingRemoval::Unmoved { attempt: journal.attempt }))
        }
        _ => Err(invalid("pending local game removal cannot be proved")),
    }
}

/// A receipt and a lease for one bottle do not prove exclusivity across
/// the application's other catalogue registrations and launch scopes.
/// No production entry point may stage a new physical move until a complete,
/// cross-container catalogue authority can be held across the transaction.
pub const fn physical_removal_available() -> bool {
    false
}

fn require_physical_removal_authority() -> io::Result<()> {
    if physical_removal_available() || cfg!(test) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot prove exclusive ownership across all configured game libraries",
        ))
    }
}

/// Recheck before presenting removal as available; this is not a lease and
/// it is intentionally repeated while holding the runtime exclusion.
pub fn preflight(owner: &InstallOwnership, protection: &Protection) -> io::Result<()> {
    require_physical_removal_authority()?;
    let held = Held::open(owner)?;
    if !absent(&held.container.fd, MARKER)? {
        return Err(invalid("local game removal needs recovery first"));
    }
    held.current_game(owner, protection).map(drop)
}

/// An exclusive local transaction. Dropping it never rolls back an unknown
/// helper result or removes any files. Its durable recovery path stays valid.
pub struct LocalRemoval {
    held: Held,
    recovery: File,
    game: File,
    directory: PathBuf,
    journal: Journal,
}

impl LocalRemoval {
    pub fn stage_checked(
        owner: &InstallOwnership,
        protection: &Protection,
        live_idle: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        require_physical_removal_authority()?;
        let held = Held::open(owner)?;
        if !absent(&held.container.fd, MARKER)? {
            return Err(invalid("local game removal needs recovery first"));
        }
        // The actual helper observes the same container while its exclusive
        // launch guard is held. A timeout or unavailable runtime never moves data.
        live_idle()?;
        let game = held.current_game(owner, protection)?;
        let attempt = Uuid::new_v4();
        let recovery_leaf = format!("{RECOVERY}{attempt}");
        let recovery = mkdir_at(&held.library.fd, &recovery_leaf)?;
        let recovery_node = node(&recovery)?;
        require_node(&recovery, recovery_node, held.library.mount)?;
        let journal = Journal { version: 1, attempt, owner: owner.clone(), recovery_node };
        write_new(&recovery, JOURNAL, &journal)?;
        held.library.fd.sync_all()?;
        let marker_draft = format!(".maltoria-archive-removal-intent-{attempt}");
        write_new(&held.container.fd, &marker_draft, &journal)?;
        exclusive_move(&held.container.fd, &marker_draft, &held.container.fd, MARKER)?;
        held.container.fd.sync_all()?;
        let directory = owner.library.join(recovery_leaf).join(RECOVERED);
        let removal = Self { held, recovery, game, directory, journal };
        removal.verify_record()?;
        let current = removal.held.game_at(&removal.held.library.fd, game_leaf(owner)?, owner)?;
        if node(&current)? != node(&removal.game)? {
            return Err(invalid("installed game directory changed while staging"));
        }
        exclusive_move(&removal.held.library.fd, game_leaf(owner)?, &removal.recovery, RECOVERED)?;
        removal.recovery.sync_all()?;
        removal.held.library.fd.sync_all()?;
        removal.verify_staged()?;
        Ok(removal)
    }

    /// Reopen an unfinished, staged operation after a crash. This does not
    /// move anything or infer whether the helper committed its edit.
    pub fn reopen_staged(owner: &InstallOwnership, expected_attempt: Uuid) -> io::Result<Self> {
        let held = Held::open(owner)?;
        let journal: Journal = read(&held.container.fd, MARKER, held.container.mount)?;
        if journal.version != 1 || journal.attempt.get_version_num() != 4
            || journal.owner != *owner || journal.attempt != expected_attempt
        {
            return Err(invalid("pending removal belongs to another installation"));
        }
        let recovery_leaf = format!("{RECOVERY}{}", journal.attempt);
        let recovery = scan::openat(&held.library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
        require_node(&recovery, journal.recovery_node, held.library.mount)?;
        let game = held.game_at(&recovery, RECOVERED, owner)?;
        let directory = owner.library.join(recovery_leaf).join(RECOVERED);
        let removal = Self { held, recovery, game, directory, journal };
        removal.verify_staged()?;
        Ok(removal)
    }

    /// If a crash occurred before movement (or after a complete rollback),
    /// this explicit operation clears only its marker. It never moves payloads.
    pub fn cancel_unmoved(owner: &InstallOwnership, expected_attempt: Uuid) -> io::Result<()> {
        let held = Held::open(owner)?;
        let journal: Journal = read(&held.container.fd, MARKER, held.container.mount)?;
        if journal.version != 1 || journal.attempt.get_version_num() != 4
            || journal.owner != *owner || journal.attempt != expected_attempt
        {
            return Err(invalid("pending removal belongs to another installation"));
        }
        let recovery_leaf = format!("{RECOVERY}{}", journal.attempt);
        let recovery = scan::openat(&held.library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
        require_node(&recovery, journal.recovery_node, held.library.mount)?;
        if !absent(&recovery, RECOVERED)? || !absent(&recovery, "removed.json")? {
            return Err(invalid("staged data needs explicit recovery"));
        }
        let game = held.game_at(&held.library.fd, game_leaf(owner)?, owner)?;
        let directory = owner.library.join(recovery_leaf).join(RECOVERED);
        Self { held, recovery, game, directory, journal }.clear_marker()
    }

    pub fn recovery_path(&self) -> &Path { &self.directory }
    pub fn attempt(&self) -> Uuid { self.journal.attempt }
    pub fn nodes(&self) -> ((u64, u64), (u64, u64), (u64, u64), (u64, u64)) {
        let owner = &self.journal.owner;
        (owner.container_node, owner.library_node, owner.game_node, self.journal.recovery_node)
    }

    fn verify_record(&self) -> io::Result<()> {
        self.held.verify()?;
        let recovery_leaf = format!("{RECOVERY}{}", self.journal.attempt);
        let live = scan::openat(&self.held.library.fd, &recovery_leaf, libc::O_DIRECTORY)?;
        require_node(&live, self.journal.recovery_node, self.held.library.mount)?;
        require_node(&self.recovery, self.journal.recovery_node, self.held.library.mount)?;
        if read::<Journal>(&self.recovery, JOURNAL, self.held.library.mount)? != self.journal
            || read::<Journal>(&self.held.container.fd, MARKER, self.held.container.mount)? != self.journal
        {
            return Err(invalid("local removal journal changed"));
        }
        Ok(())
    }

    pub fn verify_staged(&self) -> io::Result<()> {
        self.verify_record()?;
        let owner = &self.journal.owner;
        self.held.game_at(&self.recovery, RECOVERED, owner)?;
        require_node(&self.game, owner.game_node, self.held.library.mount)?;
        if !absent(&self.held.library.fd, game_leaf(owner)?)? {
            return Err(invalid("original game path changed during removal"));
        }
        Ok(())
    }

    fn clear_marker(&self) -> io::Result<()> {
        self.verify_record()?;
        let marker = name(MARKER)?;
        if unsafe { libc::unlinkat(self.held.container.fd.as_raw_fd(), marker.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.held.container.fd.sync_all()
    }

    /// Only call after definitive helper rejection, never a lost acknowledgement.
    pub fn rollback(self) -> io::Result<()> {
        self.verify_staged()?;
        let owner = &self.journal.owner;
        if !absent(&self.recovery, "removed.json")?
            || !absent(&self.held.library.fd, &terminal_name(owner))?
        {
            return Err(invalid("acknowledged removal cannot be rolled back"));
        }
        exclusive_move(&self.recovery, RECOVERED, &self.held.library.fd, game_leaf(owner)?)?;
        self.recovery.sync_all()?;
        self.held.library.fd.sync_all()?;
        self.held.game_at(&self.held.library.fd, game_leaf(owner)?, owner)?;
        write_new(&self.recovery, "rolled-back.json", &self.journal.attempt)?;
        self.clear_marker()
    }

    /// Explicit helper commit observed; keep the local recovery directory and
    /// everything in it until the user acts in their file manager.
    pub fn finish(self) -> io::Result<PathBuf> {
        self.verify_staged()?;
        let outcome = "removed.json";
        if absent(&self.recovery, outcome)? {
            write_new(&self.recovery, outcome, &self.journal.attempt)?;
        } else if read::<Uuid>(&self.recovery, outcome, self.held.library.mount)? != self.journal.attempt {
            return Err(invalid("local removal acknowledgement changed"));
        }
        let terminal = terminal_name(&self.journal.owner);
        if absent(&self.held.library.fd, &terminal)? {
            let draft = format!(".maltoria-archive-removed-draft-{}", Uuid::new_v4());
            write_new(&self.held.library.fd, &draft, &self.journal)?;
            exclusive_move(&self.held.library.fd, &draft, &self.held.library.fd, &terminal)?;
        }
        if read::<Journal>(&self.held.library.fd, &terminal, self.held.library.mount)? != self.journal {
            return Err(invalid("local removal terminal receipt changed"));
        }
        // A retry may find a visible acknowledgement published by a process
        // that died before a directory barrier. Sync both before clearing.
        self.recovery.sync_all()?;
        self.held.library.fd.sync_all()?;
        self.clear_marker()?;
        Ok(self.directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::atomic::AtomicBool};

    fn fixture() -> (tempfile::TempDir, InstallOwnership) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let source = root.join("synthetic-input");
        let library = root.join("synthetic-library");
        let container = root.join("synthetic-container");
        for path in [&source, &library, &container] { fs::create_dir(path).unwrap(); }
        fs::write(source.join("Game.exe"), b"MZsynthetic game").unwrap();
        let committed = crate::archive_install::prepare_directory(
            &source, &library, &AtomicBool::new(false),
        ).unwrap().commit("fixture game", Path::new("Game.exe")).unwrap();
        let container_node = node(&scan::open_abs(&container, true).unwrap()).unwrap();
        let actual = format!("folder:{}:{}", container.display(), committed.directory().display());
        let owner = committed.completed_ownership(Uuid::new_v4(), &container, container_node, actual).unwrap();
        committed.finish_registration().unwrap();
        (t, owner)
    }

    #[test]
    fn reveal_will_not_point_to_a_same_name_replacement_installation() {
        let (_temp, owner) = fixture();
        assert_eq!(installed_location(&owner).unwrap(), owner.owned_directory());
        fs::rename(owner.owned_directory(), owner.library().join("original held aside")).unwrap();
        fs::create_dir(owner.owned_directory()).unwrap();
        fs::write(owner.owned_directory().join("Game.exe"), b"MZsynthetic replacement").unwrap();
        assert!(installed_location(&owner).is_err());
    }

    #[test]
    fn an_acknowledged_retained_copy_cannot_be_rolled_back_by_a_late_rejection() {
        let (_temp, owner) = fixture();
        let stage = LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).unwrap();
        let attempt = stage.attempt();
        let retained = stage.recovery_path().to_path_buf();
        // Model a crash after recording the helper's affirmative reply.
        write_new(&stage.recovery, "removed.json", &attempt).unwrap();
        assert!(stage.rollback().is_err());
        assert!(!owner.owned_directory().exists());
        assert!(retained.join("Game.exe").exists());
        let same = LocalRemoval::reopen_staged(&owner, attempt).unwrap();
        assert_eq!(same.finish().unwrap(), retained);
        assert_eq!(terminal_status(&owner).unwrap().unwrap().attempt, attempt);
    }

    #[test]
    fn active_runtime_and_save_protection_each_leave_original_untouched() {
        let (_t, owner) = fixture();
        let blocked = LocalRemoval::stage_checked(&owner, &Protection::default(),
            || Err(io::Error::other("fixture still running")));
        assert!(blocked.is_err());
        let leased = scan::open_abs(owner.container(), true).unwrap();
        assert_eq!(unsafe { libc::flock(leased.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) }, 0);
        assert!(LocalRemoval::stage_checked(&owner, &Protection::default(),
            || panic!("runtime excluded before probing")).is_err());
        drop(leased);
        let saves = owner.owned_directory().join("save");
        fs::create_dir(&saves).unwrap();
        fs::write(saves.join("keep.dat"), b"synthetic save").unwrap();
        assert!(LocalRemoval::stage_checked(&owner, &Protection { protected: vec![saves.clone()] },
            || Ok(())).is_err());
        assert_eq!(fs::read(saves.join("keep.dat")).unwrap(), b"synthetic save");
        assert!(fs::read(owner.executable()).is_ok());
        assert!(!owner.container().join(MARKER).exists());
    }

    #[test]
    fn unknown_ack_survives_restart_and_retry_without_copy_or_overwrite() {
        let (_t, owner) = fixture();
        let tx = LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).unwrap();
        let path = tx.recovery_path().to_owned();
        assert!(owner.container().join(MARKER).exists());
        assert!(!owner.owned_directory().exists());
        assert_eq!(fs::read(path.join("Game.exe")).unwrap(), b"MZsynthetic game");
        let attempt = tx.attempt();
        drop(tx);
        assert_eq!(pending_status(&owner).unwrap(), Some(PendingRemoval::Staged { attempt, path: path.clone() }));
        assert!(LocalRemoval::reopen_staged(&owner, Uuid::new_v4()).is_err());
        let reopened = LocalRemoval::reopen_staged(&owner, attempt).unwrap();
        assert_eq!(reopened.attempt(), attempt);
        assert_eq!(terminal_status(&owner).unwrap(), None);
        assert_eq!(reopened.finish().unwrap(), path);
        assert!(!owner.container().join(MARKER).exists());
        assert_eq!(terminal_status(&owner).unwrap(), Some(TerminalRemoval { attempt, path: path.clone() }));
        // Discovery of retained files does not require a current container or card.
        fs::rename(owner.container(), owner.container().with_extension("not-registered")).unwrap();
        assert_eq!(terminal_status(&owner).unwrap(), Some(TerminalRemoval { attempt, path: path.clone() }));
        assert!(owner.owned_directory().parent().unwrap().is_dir());
        assert_eq!(fs::read(path.join("Game.exe")).unwrap(), b"MZsynthetic game");
        let retained = path.with_file_name("Retained original");
        fs::rename(&path, &retained).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("Game.exe"), b"MZseparate data").unwrap();
        assert!(terminal_status(&owner).is_err());
        assert_eq!(fs::read(retained.join("Game.exe")).unwrap(), b"MZsynthetic game");
        assert_eq!(fs::read(path.join("Game.exe")).unwrap(), b"MZseparate data");
    }

    #[test]
    fn discovers_the_exact_unmoved_stage_without_clearing_the_marker() {
        let (_t, owner) = fixture();
        assert_eq!(pending_status(&owner).unwrap(), None);
        let tx = LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).unwrap();
        let path = tx.recovery_path().to_owned();
        let attempt = tx.attempt();
        // Recreate the durable state after preparing the journal but before
        // moving the game, using only an owned temporary fixture directory.
        exclusive_move(&tx.recovery, RECOVERED, &tx.held.library.fd, game_leaf(&owner).unwrap()).unwrap();
        tx.recovery.sync_all().unwrap();
        tx.held.library.fd.sync_all().unwrap();
        drop(tx);

        let marker = owner.container().join(MARKER);
        let before = fs::read(&marker).unwrap();
        assert_eq!(pending_status(&owner).unwrap(), Some(PendingRemoval::Unmoved { attempt }));
        let unrelated = InstallOwnership { work: Uuid::new_v4(), ..owner.clone() };
        assert_eq!(pending_status(&unrelated).unwrap(), None);
        assert_eq!(fs::read(&marker).unwrap(), before);
        assert!(!path.exists());
        assert_eq!(fs::read(owner.executable()).unwrap(), b"MZsynthetic game");
        assert!(LocalRemoval::cancel_unmoved(&owner, Uuid::new_v4()).is_err());
        assert!(marker.is_file());
        LocalRemoval::cancel_unmoved(&owner, attempt).unwrap();
        assert_eq!(pending_status(&owner).unwrap(), None);
        assert!(owner.executable().is_file());
    }

    #[test]
    fn explicit_rejection_can_restore_only_the_original_empty_slot() {
        let (_t, owner) = fixture();
        let tx = LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).unwrap();
        let path = tx.recovery_path().to_owned();
        tx.rollback().unwrap();
        assert!(!path.exists());
        assert!(!owner.container().join(MARKER).exists());
        assert_eq!(fs::read(owner.executable()).unwrap(), b"MZsynthetic game");

        let tx = LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).unwrap();
        let path = tx.recovery_path().to_owned();
        fs::create_dir(owner.owned_directory()).unwrap();
        let sentinel = owner.owned_directory().join("other.txt");
        fs::write(&sentinel, b"independent").unwrap();
        assert!(tx.rollback().is_err());
        assert_eq!(fs::read(sentinel).unwrap(), b"independent");
        assert_eq!(fs::read(path.join("Game.exe")).unwrap(), b"MZsynthetic game");
        assert!(owner.container().join(MARKER).is_file());
    }

    #[test]
    fn a_same_name_different_game_cannot_be_moved() {
        let (_t, owner) = fixture();
        let retained = owner.library().join("Retained original");
        fs::rename(owner.owned_directory(), &retained).unwrap();
        fs::create_dir(owner.owned_directory()).unwrap();
        fs::write(owner.executable(), b"MZseparate install").unwrap();
        assert!(LocalRemoval::stage_checked(&owner, &Protection::default(), || Ok(())).is_err());
        assert_eq!(fs::read(retained.join("Game.exe")).unwrap(), b"MZsynthetic game");
        assert_eq!(fs::read(owner.executable()).unwrap(), b"MZseparate install");
    }
}
