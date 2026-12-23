//! Bounded, app-private receipt for the otherwise transient 7zz input copies.
//! No cloud/cache/source path is stored or accepted. The existing stage fd is
//! its live lease. A malformed or incomplete proof is reported, never guessed.
use super::*;
use crate::archive_install::{Stage, transaction::unlink};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::TryLockError};

const RECEIPT: &str = ".managed-input-v1";
const LIMIT: u64 = 128 * 1024;
const MAX_PARTS: usize = 128;
type Node = (u64, u64);

#[derive(Serialize, Deserialize)]
enum Record {
    Header {
        job: Uuid,
        parent: Node,
        stage: Node,
        volumes: Node,
        output: Node,
        receipt: Node,
    },
    Created {
        name: String,
        node: Node,
        limit: u64,
    },
    Complete {
        name: String,
        fingerprint: Fingerprint,
    },
}

pub(super) struct Writer(File);
impl Writer {
    pub(super) fn begin(
        stage: &mut Stage,
        parent: Node,
        volumes: &File,
        output: &File,
    ) -> io::Result<Self> {
        let file = create_file(&stage.fd, RECEIPT)?;
        let header = Record::Header {
            job: stage.transaction_id(),
            parent,
            stage: id(&stage.fd.metadata()?),
            volumes: id(&volumes.metadata()?),
            output: id(&output.metadata()?),
            receipt: id(&file.metadata()?),
        };
        let mut writer = Self(file);
        writer.record(stage, header)?;
        stage.fd.sync_all()?;
        Ok(writer)
    }
    fn record(&mut self, stage: &mut Stage, record: Record) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(&record)?;
        bytes.push(b'\n');
        self.0.write_all(&bytes)?;
        self.0.sync_all()?;
        stage.track(RECEIPT, &self.0)
    }
    pub(super) fn created(
        &mut self,
        stage: &mut Stage,
        name: &str,
        file: &File,
        limit: u64,
    ) -> io::Result<()> {
        self.record(
            stage,
            Record::Created {
                name: name.into(),
                node: id(&file.metadata()?),
                limit,
            },
        )
    }
    pub(super) fn complete(
        &mut self,
        stage: &mut Stage,
        name: &str,
        stamp: &Fingerprint,
    ) -> io::Result<()> {
        self.record(
            stage,
            Record::Complete {
                name: name.into(),
                fingerprint: stamp.clone(),
            },
        )
    }
}

pub(super) fn stage_id(name: &str) -> Option<Uuid> {
    let text = name.strip_prefix(".maltoria-archive-stage-")?;
    let id = Uuid::parse_str(text).ok()?;
    (id.get_version_num() == 4 && id.to_string() == text).then_some(id)
}

fn open_sub(root: &Root, name: &str, node: Node) -> io::Result<Option<File>> {
    match scan::openat(&root.fd, name, libc::O_DIRECTORY) {
        Ok(fd) if id(&fd.metadata()?) == node && scan::mount_id(&fd)? == root.mount => Ok(Some(fd)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(invalid("private input directory changed")),
    }
}

/// None means live/already gone. Missing files are allowed because a preceding
/// cleanup may itself have stopped; nonmatching or unrecorded files are not.
pub(super) fn reclaim(data: &Root, name: &str, job_id: Uuid) -> io::Result<Option<u64>> {
    let path = data.path.join(name);
    let dir = match scan::openat(&data.fd, name, libc::O_DIRECTORY) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match dir.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let root = Root {
        fd: dir,
        path,
        mount: data.mount,
    };
    let m = root.fd.metadata()?;
    if m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
        || scan::mount_id(&root.fd)? != data.mount
    {
        return Err(invalid("private input stage changed"));
    }
    data.verify()?;
    root.verify()?;
    let receipt = scan::openat(&root.fd, RECEIPT, libc::O_RDONLY)?;
    let rm = receipt.metadata()?;
    if !rm.is_file()
        || rm.nlink() != 1
        || rm.uid() != m.uid()
        || rm.mode() & 0o077 != 0
        || rm.len() > LIMIT
        || scan::mount_id(&receipt)? != data.mount
    {
        return Err(invalid("invalid private input receipt"));
    }
    let mut raw = Vec::new();
    (&receipt).take(LIMIT + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > LIMIT || !raw.ends_with(b"\n") {
        return Err(invalid("incomplete private input receipt"));
    }
    let mut rows = raw.strip_suffix(b"\n").unwrap().split(|b| *b == b'\n');
    let Some(Record::Header {
        job,
        parent,
        stage,
        volumes,
        output,
        receipt: recorded,
    }) = rows
        .next()
        .map(serde_json::from_slice::<Record>)
        .transpose()?
    else {
        return Err(invalid("missing private input header"));
    };
    if job != job_id || stage != id(&m) || parent != id(&data.fd.metadata()?) || recorded != id(&rm)
    {
        return Err(invalid("private input receipt owner changed"));
    }
    let mut parts: BTreeMap<String, (Node, u64, Option<Fingerprint>)> = BTreeMap::new();
    for row in rows {
        match serde_json::from_slice(row)? {
            Record::Created { name, node, limit }
                if safe_component(&name)
                    && limit > 0
                    && parts.len() < MAX_PARTS
                    && !parts.contains_key(&name) =>
            {
                parts.insert(name, (node, limit, None));
            }
            Record::Complete { name, fingerprint }
                if parts.get(&name).is_some_and(|v| v.2.is_none()) =>
            {
                parts.get_mut(&name).unwrap().2 = Some(fingerprint);
            }
            _ => return Err(invalid("invalid private input ledger")),
        }
    }
    // Check the entire, fixed-depth layout before deleting anything. Never
    // enumerate and recursively delete arbitrary filesystem content.
    if scan::names_native(&root.fd, 3)?
        .iter()
        .any(|n| ![VOLUMES, OUTPUT, RECEIPT].contains(&n.as_str()))
    {
        return Err(invalid("unexpected private input stage contents"));
    }
    let out = open_sub(&root, OUTPUT, output)?;
    if let Some(dir) = out.as_ref() {
        scan::names_native(dir, 0)?;
    }
    let vol = open_sub(&root, VOLUMES, volumes)?;
    let mut files = Vec::new();
    if let Some(dir) = &vol {
        // Open by recorded spelling: native macOS enumeration can give a
        // decomposed spelling for the very same path. Compare cardinality
        // and identities rather than treating two Unicode spellings as two files.
        let count = scan::names_native(dir, MAX_PARTS)?.len();
        let mut seen = BTreeSet::new();
        for (leaf, (node, limit, stamp)) in parts {
            let file = match scan::openat(dir, &leaf, libc::O_RDONLY) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            let fm = file.metadata()?;
            if id(&fm) != node
                || !seen.insert(node)
                || !fm.is_file()
                || fm.nlink() != 1
                || fm.uid() != m.uid()
                || fm.len() > limit
                || fm.mode() & 0o077 != 0
                || scan::mount_id(&file)? != data.mount
                || stamp.as_ref().is_some_and(|s| *s != Fingerprint::from(&fm))
            {
                return Err(invalid("private input file changed"));
            }
            files.push((leaf, file, Fingerprint::from(&fm), fm.len()));
        }
        if files.len() != count {
            return Err(invalid("unrecorded private input"));
        }
    }
    let mut bytes = 0_u64;
    if let Some(dir) = vol {
        for (leaf, original, stamp, len) in files {
            root.verify()?;
            let live =
                open_sub(&root, VOLUMES, volumes)?.ok_or_else(|| invalid("private input moved"))?;
            let now = scan::openat(&live, &leaf, libc::O_RDONLY)?;
            if Fingerprint::from(&now.metadata()?) != stamp
                || Fingerprint::from(&original.metadata()?) != stamp
            {
                return Err(invalid("private input changed during cleanup"));
            }
            unlink(&dir, &leaf, 0)?;
            bytes = bytes.saturating_add(len);
        }
        root.verify()?;
        if open_sub(&root, VOLUMES, volumes)?.is_some() {
            unlink(&root.fd, VOLUMES, libc::AT_REMOVEDIR)?;
        }
    }
    root.verify()?;
    if open_sub(&root, OUTPUT, output)?.is_some() {
        unlink(&root.fd, OUTPUT, libc::AT_REMOVEDIR)?;
    }
    root.verify()?;
    let live = scan::openat(&root.fd, RECEIPT, libc::O_RDONLY)?;
    if Fingerprint::from(&live.metadata()?) != Fingerprint::from(&rm) {
        return Err(invalid("private input receipt changed"));
    }
    unlink(&root.fd, RECEIPT, 0)?;
    root.verify()?;
    unlink(&data.fd, name, libc::AT_REMOVEDIR)?;
    data.fd.sync_all()?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    use tempfile::tempdir;
    const TEST_MODE: &str = "MALTORIA_TEST_MANAGED_RECEIPT_CHILD";
    #[test]
    fn managed_receipt_interruption_child() {
        let Some(base) = std::env::var_os(TEST_MODE) else {
            return;
        };
        let data = Root::open(Path::new(&base)).unwrap();
        let parent = id(&data.fd.metadata().unwrap());
        let mut stage = Stage::new(data).unwrap();
        let vol = mkdir_at(&stage.fd, VOLUMES).unwrap();
        let out = mkdir_at(&stage.fd, OUTPUT).unwrap();
        let mut receipt = Writer::begin(&mut stage, parent, &vol, &out).unwrap();
        for (name, content, finish) in [
            ("first", b"one".as_slice(), true),
            ("second", b"half", false),
        ] {
            let mut f = create_file(&vol, name).unwrap();
            receipt.created(&mut stage, name, &f, 16).unwrap();
            f.write_all(content).unwrap();
            f.sync_all().unwrap();
            if finish {
                receipt
                    .complete(&mut stage, name, &Fingerprint::from(&f.metadata().unwrap()))
                    .unwrap();
            }
        }
        // Model an ordinary abrupt shutdown without invoking any destructors.
        std::process::exit(0);
    }
    #[test]
    fn managed_receipt_recovers_only_owned_copies_after_exit() {
        for change in [false, true] {
            let tmp = tempdir().unwrap();
            let p = tmp.path().canonicalize().unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(p.join("source.zip"), b"keep me").unwrap();
            let child=Command::new(std::env::current_exe().unwrap())
                .args(["--exact","archive_install::external::managed_receipt::tests::managed_receipt_interruption_child"])
                .env(TEST_MODE,&p).status().unwrap();
            assert!(child.success());
            let dir = fs::read_dir(&p)
                .unwrap()
                .filter_map(Result::ok)
                .find(|e| stage_id(&e.file_name().to_string_lossy()).is_some())
                .unwrap()
                .path();
            if change {
                fs::write(dir.join(VOLUMES).join("first"), b"changed").unwrap();
            }
            let report = cleanup_leftover_extractions(&p, &BTreeSet::new(), false).unwrap();
            assert_eq!(report.pending_managed, usize::from(change));
            assert_eq!(report.removed_dirs, usize::from(!change));
            assert_eq!(dir.exists(), change);
            if change {
                assert_eq!(fs::read(dir.join(VOLUMES).join("second")).unwrap(), b"half");
            } else {
                assert_eq!(report.freed_bytes, 7);
            }
            assert_eq!(fs::read(p.join("source.zip")).unwrap(), b"keep me");
        }
    }
    #[test]
    fn managed_receipt_keeps_live_lease_and_only_stage_drop_removes_copy() {
        let tmp = tempdir().unwrap();
        let p = tmp.path().canonicalize().unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        let source = p.join("source.zip");
        fs::write(&source, b"payload").unwrap();
        let parts = vec![Volume {
            name: "a.zip".into(),
            reader: File::open(&source).unwrap(),
            len: 7,
            sha256: format!("{:x}", Sha256::digest(b"payload")),
        }];
        let held = ManagedVolumes::prepare(
            &p,
            "a.zip".into(),
            parts,
            &AtomicBool::new(false),
            &mut StandaloneBudget,
        )
        .unwrap();
        let path = held.path().unwrap().to_owned();
        let report = cleanup_leftover_extractions(&p, &BTreeSet::new(), false).unwrap();
        assert_eq!(report, LeftoverCleanupReport::default());
        assert!(path.exists());
        drop(held);
        assert!(!path.exists());
        assert_eq!(fs::read(source).unwrap(), b"payload");
        // A named directory without a receipt is not automatically ours.
        let unknown = p.join(format!(".maltoria-archive-stage-{}", Uuid::new_v4()));
        fs::create_dir(&unknown).unwrap();
        fs::write(unknown.join("keep"), b"unknown").unwrap();
        let report = cleanup_leftover_extractions(&p, &BTreeSet::new(), false).unwrap();
        assert_eq!(report.pending_managed, 1);
        assert_eq!(fs::read(unknown.join("keep")).unwrap(), b"unknown");
    }
}
