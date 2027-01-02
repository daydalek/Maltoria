//! Only official bundled 7zz reads private verified input copies. Maltoria creates
//! every output through the same manifest, budget and no-overwrite transaction
//! as native ZIP. Nothing here opens a GUI, runs a game or cleans user originals.
mod listing;
mod process;
use super::{
    MAX_ENTRIES, MAX_FILE, Manifest, Origin, PreparedInstall, Root, StagingBudget, external,
    extract, invalid, stopped,
};
use flate2::Crc;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
const MAX_LISTING: u64 = 32 << 20;
const MAX_COMMANDS: usize = 1024;
const MAX_REPEATED_SOLID_BYTES: u64 = 8 << 30;
const MAX_BATCH_TIME: Duration = Duration::from_secs(4 * 3600);
pub struct VerifiedGroup {
    pub entry: String,
    pub parts: Vec<external::Volume>,
}
/// Session-owned decoding input. Never formatted or cloned by the decoder.
pub struct SessionSecret(Vec<u8>);
impl SessionSecret {
    /// Borrow the exact submitted text for an explicitly requested credential-store save.
    /// Only called after this password's entire extraction has verified.
    pub fn validated_text(&self) -> &str {
        std::str::from_utf8(&self.0).expect("session secret originated as UTF-8 text")
    }
    pub fn new(s: String) -> io::Result<Self> {
        let secret = Self(s.into_bytes());
        if secret.0.is_empty()
            || secret.0.len() > 1024
            || secret.0.iter().any(|b| matches!(b, 0 | b'\r' | b'\n'))
        {
            return Err(invalid("password must be one nonempty line"));
        }
        Ok(secret)
    }
}
impl Drop for SessionSecret {
    fn drop(&mut self) {
        for b in &mut self.0 {
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}
#[derive(Debug)]
pub enum ManagedIssue {
    PasswordRequired,
    PasswordOrDamaged,
    MissingVolume,
    InputChanged,
    InvalidManifest,
    DecodeFailed,
    NoEntrypoint,
    Unsupported,
    Cancelled,
    WorkspaceSpace(io::Error),
    Other(io::Error),
}
impl From<io::Error> for ManagedIssue {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::Interrupted {
            Self::Cancelled
        } else if e.get_ref().is_some_and(|cause| cause.is::<super::NoEntrypoint>()) {
            Self::NoEntrypoint
        } else {
            Self::Other(e)
        }
    }
}
fn handler(path: &Path) -> Result<&'static str, ManagedIssue> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid archive name"))?
        .to_ascii_lowercase();
    for (suffix, mode) in [
        (".7z.001", "-t7z.split"),
        (".zip.001", "-tzip.split"),
        (".7z", "-t7z"),
        (".zip", "-tzip"),
    ] {
        if name.ends_with(suffix) {
            return Ok(mode);
        }
    }
    if name.ends_with(".rar") || name.ends_with(".rar.001") {
        let mut sig = [0; 8];
        File::open(path)?.read_exact(&mut sig)?;
        return match (&sig[..], name.ends_with(".001")) {
            (b"Rar!\x1a\x07\x01\x00", false) => Ok("-trar5"),
            (b"Rar!\x1a\x07\x01\x00", true) => Ok("-trar5.split"),
            (s, false) if s.starts_with(b"Rar!\x1a\x07\x00") => Ok("-trar"),
            (s, true) if s.starts_with(b"Rar!\x1a\x07\x00") => Ok("-trar.split"),
            _ => Err(invalid("invalid RAR signature").into()),
        };
    }
    Err(ManagedIssue::Unsupported)
}
struct Group {
    inputs: external::ManagedVolumes,
    format: &'static str,
    entries: Vec<listing::Entry>,
    stream: Option<(u64, usize)>,
}
fn check(
    info: &process::Outcome,
    prompted: bool,
    secret: Option<&SessionSecret>,
    encrypted: bool,
    known_member: impl Fn(&str) -> bool,
) -> Result<(), ManagedIssue> {
    if info.status.success() {
        return Ok(());
    }
    let diag = String::from_utf8_lossy(&info.diag);
    if diag
        .lines()
        .any(|l| l.starts_with("Missing volume : ") || l.starts_with("ERROR: Missing volume"))
    {
        return Err(ManagedIssue::MissingVolume);
    }
    if prompted
        || (encrypted
            && diag.lines().any(|l| {
                l.starts_with("ERROR: Wrong password")
                    || l.starts_with("ERROR: Data Error in encrypted file")
                    || l.starts_with("ERROR: CRC Failed in encrypted file")
            }))
    {
        return Err(if secret.is_none() {
            ManagedIssue::PasswordRequired
        } else {
            ManagedIssue::PasswordOrDamaged
        });
    }
    if diag
        .lines()
        .filter_map(|l| l.strip_prefix("ERROR: Unsupported Method : "))
        .any(known_member)
    {
        return Err(ManagedIssue::Unsupported);
    }
    Err(ManagedIssue::DecodeFailed)
}
fn list(
    tool: &Path,
    path: &Path,
    format: &str,
    filter: Option<&str>,
    pw: Option<&SessionSecret>,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<listing::Entry>, ManagedIssue> {
    let mut args = vec!["l", "-slt", "-ba", "-ssc", "-spd", "-r-", format];
    if let Some(o) = filter {
        args.push(o);
    }
    let mut child = process::Decoder::start(tool, path, &args, pw, cancel, MAX_LISTING, deadline)?;
    let mut buf = Vec::new();
    child.read_to_end(&mut buf)?;
    check(
        &child.finish()?,
        buf.starts_with(b"\nEnter password:\n"),
        pw,
        false,
        |_| false,
    )?;
    listing::parse(&buf).map_err(|_| ManagedIssue::InvalidManifest)
}
/// Single-password convenience for a selection whose groups share a password.
#[allow(clippy::too_many_arguments)]
pub fn prepare_groups_at_with_budget<B: StagingBudget>(
    groups: Vec<VerifiedGroup>,
    private_data: &Path,
    library_root: &Path,
    node: (u64, u64),
    helper: &Path,
    password: Option<&SessionSecret>,
    cancel: &AtomicBool,
    make_budget: impl FnMut() -> B,
) -> Result<PreparedInstall, ManagedIssue> {
    prepare(
        groups,
        private_data,
        library_root,
        node,
        helper,
        |_| password,
        cancel,
        make_budget,
        &mut None,
    )
}
/// Original group index is returned for retry. The entire selection is one
/// no-overwrite transaction, even with different passwords across its groups.
#[allow(clippy::too_many_arguments)]
pub fn prepare_groups_with_passwords_at_with_budget<B: StagingBudget>(
    groups: Vec<VerifiedGroup>,
    private_data: &Path,
    library_root: &Path,
    node: (u64, u64),
    helper: &Path,
    passwords: &BTreeMap<usize, SessionSecret>,
    cancel: &AtomicBool,
    make_budget: impl FnMut() -> B,
) -> Result<PreparedInstall, (Option<usize>, ManagedIssue)> {
    let mut current = None;
    prepare(
        groups,
        private_data,
        library_root,
        node,
        helper,
        |i| passwords.get(&i),
        cancel,
        make_budget,
        &mut current,
    )
    .map_err(|e| (current, e))
}
#[allow(clippy::too_many_arguments)]
fn prepare<'a, B: StagingBudget>(
    groups: Vec<VerifiedGroup>,
    private_data: &Path,
    library_root: &Path,
    node: (u64, u64),
    helper: &Path,
    secret_for: impl Fn(usize) -> Option<&'a SessionSecret>,
    cancel: &AtomicBool,
    mut make_budget: impl FnMut() -> B,
    current: &mut Option<usize>,
) -> Result<PreparedInstall, ManagedIssue> {
    stopped(cancel)?;
    if !helper.is_absolute() || helper.file_name().is_none_or(|s| s != "7zz") {
        return Err(invalid("expected a bundled absolute decoder path").into());
    }
    let m = match fs::symlink_metadata(helper) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ManagedIssue::Unsupported),
        v => v?,
    };
    if !m.is_file() || m.mode() & 0o111 == 0 || m.mode() & 0o022 != 0 {
        return Err(invalid("bundled decoder is not a protected executable").into());
    }
    if groups.is_empty()
        || groups.len() > 128
        || groups
            .iter()
            .try_fold(0usize, |n, g| n.checked_add(g.parts.len()))
            .is_none_or(|n| n > 128)
    {
        return Err(invalid("invalid number of managed volumes").into());
    }
    let root = Root::open_expected(library_root, Some(node))?;
    let deadline = Instant::now() + MAX_BATCH_TIME;
    let mut commands = groups.len();
    let mut repeated = 0u64;
    let mut unsupported = false;
    let mut manifest = Manifest::default();
    let mut opened = Vec::new();
    let mut count = 0usize;
    for (gi, g) in groups.into_iter().enumerate() {
        *current = Some(gi);
        let pw = secret_for(gi);
        stopped(cancel)?;
        let inputs = external::ManagedVolumes::prepare(
            private_data,
            g.entry,
            g.parts,
            cancel,
            &mut make_budget(),
        ).map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => ManagedIssue::InputChanged,
            io::ErrorKind::StorageFull | io::ErrorKind::WouldBlock => ManagedIssue::WorkspaceSpace(e),
            _ => e.into(),
        })?;
        let path = inputs.path()?;
        let format = handler(path)?;
        let items = list(helper, path, format, None, pw, cancel, deadline)?;
        count = count
            .checked_add(items.len())
            .filter(|n| *n <= MAX_ENTRIES)
            .ok_or_else(|| invalid("archive entry budget exceeded"))?;
        let mut seen = BTreeSet::new();
        for (i, e) in items.iter().enumerate() {
            if e.size > MAX_FILE || !seen.insert(crate::folded_path(&e.name)) {
                return Err(ManagedIssue::InvalidManifest);
            }
            manifest.insert(
                &e.name,
                e.size,
                (!e.directory).then_some(Origin::Managed(gi, i)),
                None,
            ).map_err(|_| ManagedIssue::InvalidManifest)?;
        }
        if items.iter().any(|e| e.encrypted) && pw.is_none() {
            return Err(ManagedIssue::PasswordRequired);
        }
        // Upstream 26.06's List.cpp enumerates increasing item indices; its
        // 7zExtract.cpp (allFilesMode) consumes the same indices. Limit this
        // optimization to that handler, with CRC + size on EACH nonempty file.
        // RAR and AES ZIP stay independently selected. A mismatch abandons the
        // entire staging tree, never substitutes bytes/guesses member order.
        let stream =
            if format.starts_with("-t7z") && items.iter().all(|e| e.size == 0 || e.crc.is_some()) {
                items
                    .iter()
                    .rposition(|e| !e.directory)
                    .map(|last| (items.iter().map(|e| e.size).sum(), last))
            } else {
                None
            };
        let files = items.iter().filter(|e| !e.directory);
        let names: BTreeSet<_> = files
            .clone()
            .filter(|e| e.name.contains('_'))
            .map(|e| &e.name)
            .collect();
        let dirs = items.iter().filter(|e| e.directory && e.name.contains('_'));
        commands = commands.saturating_add(
            dirs.clone().count()
                + usize::from(!names.is_empty())
                + if stream.is_some() {
                    1
                } else {
                    files.clone().count()
                },
        );
        if stream.is_none() && (format.starts_with("-t7z") || items.iter().any(|e| e.solid)) {
            let mut prefix = 0u64;
            for e in files {
                prefix = prefix.saturating_add(e.size);
                repeated = repeated.saturating_add(prefix);
            }
        }
        unsupported |= commands > MAX_COMMANDS
            || repeated > MAX_REPEATED_SOLID_BYTES
            || items.iter().any(|e| e.needs_external);
        if !unsupported {
            // Piped 7zz substitutes "_" for LF in displayed names. Match
            // possibly ambiguous file names in one literal, case-sensitive
            // re-list; directories are selected independently, not inferred.
            for e in dirs {
                if !list(
                    helper,
                    path,
                    format,
                    Some(&format!("-i!{}", e.name)),
                    pw,
                    cancel,
                    deadline,
                )?
                .iter()
                .any(|v| v.name == e.name && v.directory)
                {
                    return Err(ManagedIssue::InvalidManifest);
                }
            }
            if !names.is_empty() {
                let mut selection = tempfile::NamedTempFile::new_in(private_data)?;
                for name in &names {
                    writeln!(selection, "{name}")?;
                }
                selection.flush()?;
                let f = selection
                    .path()
                    .to_str()
                    .ok_or_else(|| invalid("non-UTF8 private data path"))?;
                let filtered = list(
                    helper,
                    path,
                    format,
                    Some(&format!("-i@{f}")),
                    pw,
                    cancel,
                    deadline,
                )?;
                let observed: BTreeSet<_> = filtered
                    .iter()
                    .filter(|e| !e.directory)
                    .map(|e| &e.name)
                    .collect();
                if observed != names {
                    return Err(ManagedIssue::InvalidManifest);
                }
            }
        }
        opened.push(Group {
            inputs,
            format,
            entries: items,
            stream,
        });
    }
    if unsupported {
        return Err(ManagedIssue::Unsupported);
    }
    *current = None;
    let mut issue = None;
    let mut stream = None;
    let prepared = extract(manifest, root, cancel, &mut make_budget(), |node, file| {
        let Some(Origin::Managed(gi, i)) = node.origin else {
            return Err(invalid("invalid managed source"));
        };
        *current = Some(gi);
        let g = &opened[gi];
        let pw = secret_for(gi);
        let e = &g.entries[i];
        let mut hash = Sha256::new();
        let mut crc = Crc::new();
        let mut write = |data: &[u8]| -> io::Result<()> {
            file.write_all(data)?;
            hash.update(data);
            crc.update(data);
            Ok(())
        };
        let mut buf = [0; 65536];
        let mut count = 0u64;
        let done = if let Some((total, last)) = g.stream {
            if stream.is_none() {
                stream = Some(process::Decoder::start(
                    helper,
                    g.inputs.path()?,
                    &["x", "-so", "-bso0", g.format],
                    pw,
                    cancel,
                    total,
                    deadline,
                )?);
            }
            let mut input = stream.as_mut().unwrap().take(e.size);
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                write(&buf[..n])?;
                count += n as u64;
            }
            if i == last || count != e.size {
                Some(stream.take().unwrap().finish()?)
            } else {
                None
            }
        } else {
            let sel = format!("-i!{}", e.name);
            let mut child = process::Decoder::start(
                helper,
                g.inputs.path()?,
                &["x", "-so", "-bso0", "-ssc", "-spd", "-r-", g.format, &sel],
                pw,
                cancel,
                e.size,
                deadline,
            )?;
            loop {
                let n = child.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                write(&buf[..n])?;
            }
            let result = child.finish()?;
            count = result.bytes;
            Some(result)
        };
        if let Some(result) = done
            && let Err(err) = check(
                &result,
                false,
                pw,
                e.encrypted || g.entries.iter().any(|e| e.encrypted),
                |n| {
                    if g.stream.is_some() {
                        g.entries.iter().any(|v| !v.directory && n == v.name)
                    } else {
                        n == e.name
                    }
                },
            )
        {
            issue = Some(err);
            return Err(invalid("decoder failed before publication"));
        }
        if count != e.size || e.crc.is_some_and(|c| c != crc.sum()) {
            // With visible headers, a wrong 7z password may yield plaintext-
            // shaped bytes before the final CRC diagnostic. Never publish or
            // retry a different password automatically; keep the prompt usable.
            if e.encrypted && pw.is_some() {
                issue = Some(ManagedIssue::PasswordOrDamaged);
            } else {
                issue = Some(ManagedIssue::DecodeFailed);
            }
            return Err(invalid("decoded member does not match length or checksum"));
        }
        file.sync_all()?;
        Ok(hash.finalize().into())
    });
    if let Some(e) = issue {
        return Err(e);
    }
    let p = prepared?;
    for g in opened {
        g.inputs.path()?;
    }
    stopped(cancel)?;
    Ok(p)
}

#[cfg(test)]
mod tests;
