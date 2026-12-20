//! Seekable library bundle. An optional save pack prefix shares the native
//! per-set codec. Independent game members follow. Opening reads only indexes.
use super::*;
use crate::archive_install::{
    PreparedInstall,
    portable::{self, Tree},
};
use std::sync::atomic::{AtomicBool, Ordering};

const MAGIC: &[u8; 8] = b"MALTLIB1";
const END: &[u8; 8] = b"MALTEND1";
const LIMIT: u64 = 32 << 20;
const RESERVE: u64 = 16 << 20;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Part {
    key: String,
    offset: u64,
    len: u64,
    sha256: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Catalog<C> {
    version: u32,
    records: C,
    saves_end: u64,
    saves_index: Option<String>,
    games: Vec<Part>,
}
pub struct Reader<C> {
    file: File,
    catalog: Catalog<C>,
    fingerprint: String,
    saves: Option<PackReader>,
}

impl<C: serde::de::DeserializeOwned> Reader<C> {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        Self::read(file)
    }
    fn read(mut file: File) -> Result<Self> {
        let m = file.metadata()?;
        require(m.is_file() && m.len() >= 56, "invalid library pack")?;
        file.rewind()?;
        require(
            exact_bytes(&mut file, 8, 8)? == MAGIC,
            "invalid library magic",
        )?;
        file.seek(SeekFrom::End(-(FOOT_LEN as i64)))?;
        let n = read_len(&mut file)?;
        require(
            n <= LIMIT && n <= m.len() - 56,
            "invalid library index length",
        )?;
        let hash = exact_bytes(&mut file, 32, 32)?;
        require(
            exact_bytes(&mut file, 8, 8)? == END,
            "invalid library footer",
        )?;
        let start = m.len() - FOOT_LEN - n;
        file.seek(SeekFrom::Start(start))?;
        let bytes = exact_bytes(&mut file, n, LIMIT)?;
        let digest = Sha256::digest(&bytes);
        require(digest[..] == hash, "library index digest mismatch")?;
        let catalog: Catalog<C> = serde_json::from_slice(&bytes)?;
        require(
            catalog.version == 1
                && catalog.games.len() <= GAMES
                && (8..=start).contains(&catalog.saves_end),
            "invalid library index",
        )?;
        let saves = if let Some(expected) = &catalog.saves_index {
            let reader = PackReader::from_prefix(file.try_clone()?, catalog.saves_end, MAGIC)?;
            require(&reader.fingerprint() == expected, "save index changed")?;
            Some(reader)
        } else {
            require(catalog.saves_end == 8, "unclaimed prefix")?;
            None
        };
        let mut offset = catalog.saves_end;
        let mut ids = BTreeSet::new();
        for part in &catalog.games {
            require(
                valid_hash(&part.key)
                    && ids.insert(&part.key)
                    && part.offset == offset
                    && valid_hash(&part.sha256)
                    && part.len > 8,
                "invalid library member",
            )?;
            offset = offset
                .checked_add(part.len)
                .filter(|v| *v <= start)
                .ok_or_else(|| bad("invalid library extent"))?;
        }
        require(offset == start, "unclaimed member bytes")?;
        Ok(Self {
            file,
            catalog,
            fingerprint: format!("{digest:x}"),
            saves,
        })
    }
    pub fn records(&self) -> &C {
        &self.catalog.records
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn games(&self) -> impl Iterator<Item = (&str, u64)> {
        self.catalog.games.iter().map(|p| (p.key.as_str(), p.len))
    }
    pub fn saves(&self) -> &[GameInfo] {
        self.saves.as_ref().map_or(&[], PackReader::index)
    }
    pub fn import_saves(&mut self, set: &str, repo: &Repository) -> Result<Vec<String>> {
        self.saves
            .as_mut()
            .ok_or_else(|| bad("no embedded saves"))?
            .import(set, repo)
    }
    pub fn prepare(
        &mut self,
        key: &str,
        root: &Path,
        cancel: &AtomicBool,
    ) -> Result<PreparedInstall> {
        self.prepare_with_budget(
            key,
            root,
            cancel,
            &mut crate::archive_install::StandaloneBudget,
        )
    }
    pub fn prepare_with_budget(
        &mut self,
        key: &str,
        root: &Path,
        cancel: &AtomicBool,
        budget: &mut impl crate::archive_install::StagingBudget,
    ) -> Result<PreparedInstall> {
        let part = self
            .catalog
            .games
            .iter()
            .find(|p| p.key == key)
            .ok_or_else(|| bad("missing game member"))?;
        self.file.seek(SeekFrom::Start(part.offset))?;
        let mut stream = HashRead {
            inner: (&mut self.file).take(part.len),
            hash: Sha256::new(),
            count: 0,
        };
        let install = portable::prepare_with_budget(&mut stream, part.len, root, cancel, budget)?;
        require(
            stream.count == part.len && format!("{:x}", stream.hash.finalize()) == part.sha256,
            "game member digest mismatch",
        )?;
        Ok(install)
    }
}

/// Keep the same reviewed filesystem directory across the confirmation dialog.
pub struct Output {
    target: Destination,
    path: std::path::PathBuf,
    pub available: u64,
    pub estimate: u64,
    fat: bool,
}
fn is_fat(dir: &File) -> Result<bool> {
    use std::os::fd::AsRawFd;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the output refers to a live directory descriptor. Only read
    // the initialized filesystem type on a successful fstatfs call.
    if unsafe { libc::fstatfs(dir.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    #[cfg(target_os = "linux")]
    {
        Ok(info.f_type == libc::MSDOS_SUPER_MAGIC)
    }
    #[cfg(target_os = "macos")]
    {
        Ok(info.f_fstypename.starts_with(&[109, 115, 100, 111, 115, 0]))
    }
}

impl Output {
    pub fn review(
        path: &Path,
        repo: &Repository,
        records: &impl Serialize,
        trees: &[(&str, &Tree)],
        saves: &[GameSelection],
    ) -> Result<Self> {
        let target = Destination::open(path, Some(repo.root()))?;
        let parent = path
            .parent()
            .ok_or_else(|| bad("missing parent"))?
            .canonicalize()?;
        let mut estimate =
            serde_json::to_vec(records)?.len() as u64 + 512 + 256 * trees.len() as u64;
        require(estimate <= LIMIT, "library index too large")?;
        let mut keys = BTreeSet::new();
        for (key, tree) in trees {
            require(
                valid_hash(key)
                    && keys.insert(key)
                    && !parent.starts_with(tree.path())
                    && !repo.root().starts_with(tree.path()),
                "invalid game source or overlapping output",
            )?;
            estimate = estimate
                .checked_add(tree.bytes())
                .ok_or_else(|| bad("size overflow"))?;
        }
        if !saves.is_empty() {
            let report = preflight(saves, repo)?;
            require(report.missing.is_empty(), "incomplete save history")?;
            estimate += report.estimated_bytes;
        }
        Ok(Self {
            fat: is_fat(&target.dir)?,
            target,
            path: parent.clone(),
            estimate,
            available: crate::batch::available_bytes(&parent)?,
        })
    }
    pub fn exceeds_file_limit(&self) -> bool {
        self.fat && self.estimate > u32::MAX as u64
    }
    pub fn fits(&self) -> bool {
        !self.exceeds_file_limit() && self.available >= self.estimate.saturating_add(RESERVE)
    }
    pub fn export<C: Serialize + serde::de::DeserializeOwned>(
        &self,
        repo: &Repository,
        records: &C,
        trees: &[(&str, &Tree)],
        saves: &[GameSelection],
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> Result<()> {
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok::<(), io::Error>(())
            }
        };
        check()?;
        require(
            !self.exceeds_file_limit(),
            "pack may exceed FAT32 file size limit",
        )?;
        if crate::batch::available_bytes(&self.path)? < self.estimate.saturating_add(RESERVE) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let mut stage = PrivateNode::new(&self.target.dir, ".maltoria-library-", false)?;
        let file = &mut stage.file;
        file.write_all(MAGIC)?;
        let mut catalog = Catalog {
            version: 1,
            records,
            saves_end: 8,
            saves_index: None,
            games: vec![],
        };
        if !saves.is_empty() {
            let _lock = repo.lock()?;
            let mut members = vec![];
            for selection in saves {
                check()?;
                members.push(write_member(repo, file, selection)?);
                progress(file.stream_position()?);
            }
            write_footer(file, members, None)?;
            catalog.saves_end = file.stream_position()?;
            let mut reader = PackReader::from_prefix(file.try_clone()?, catalog.saves_end, MAGIC)?;
            for info in reader.index.games.clone() {
                check()?;
                reader.verify(&info, |_, _, _| check())?;
            }
            catalog.saves_index = Some(reader.fingerprint());
            file.seek(SeekFrom::Start(catalog.saves_end))?;
        }
        for (key, tree) in trees {
            check()?;
            require(!self.path.starts_with(tree.path()), "output inside game")?;
            let offset = file.stream_position()?;
            let mut done = offset;
            let sha256 = tree.write(file, cancel, |n| {
                done += n;
                progress(done)
            })?;
            require(done - offset == tree.bytes(), "game length changed")?;
            catalog.games.push(Part {
                key: key.to_string(),
                offset,
                len: tree.bytes(),
                sha256,
            });
        }
        let bytes = serde_json::to_vec(&catalog)?;
        require(bytes.len() as u64 <= LIMIT, "library index too large")?;
        file.write_all(&bytes)?;
        file.write_all(&(bytes.len() as u64).to_le_bytes())?;
        file.write_all(&Sha256::digest(&bytes))?;
        file.write_all(END)?;
        file.sync_all()?;
        Reader::<C>::read(file.try_clone()?)?;
        check()?;
        self.target.publish(&stage)?;
        self.target.dir.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    #[test]
    fn reads_catalog_only_then_installs_exactly_one_tree() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().canonicalize().unwrap();
        let repo = Repository::open(base.join("repo")).unwrap();
        let source = base.join("source");
        let library = base.join("target");
        fs::create_dir_all(source.join("bin")).unwrap();
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::create_dir(&library).unwrap();
        fs::write(source.join("bin/game.exe"), b"MZgame").unwrap();
        fs::write(source.join("data.dat"), b"asset").unwrap();
        let stop = AtomicBool::new(false);
        let tree = Tree::scan(&source, &stop).unwrap();
        let path = base.join("move.maltlib");
        let key = "d".repeat(64);
        let second = "b".repeat(64);
        let trees = [(key.as_str(), &tree), (second.as_str(), &tree)];
        let meta = vec!["one".to_string(), "two".to_string()];
        let plan = Output::review(&path, &repo, &meta, &trees, &[]).unwrap();
        assert!(plan.estimate >= tree.bytes() * 2);
        let mut done = 0;
        plan.export(&repo, &meta, &trees, &[], &stop, |n| done = n)
            .unwrap();
        assert_eq!(done, 8 + tree.bytes() * 2);
        assert!(fs::metadata(&path).unwrap().len() <= plan.estimate);
        assert!(Output::review(&path, &repo, &meta, &trees, &[]).is_err());
        let mut f = File::options().write(true).open(&path).unwrap();
        f.seek(SeekFrom::Start(8 + tree.bytes() - 1)).unwrap();
        f.write_all(b"!").unwrap();
        let mut reader = Reader::<Vec<String>>::open(&path).unwrap();
        assert_eq!(reader.records(), &meta);
        assert!(reader.prepare(&key, &library, &stop).is_err());
        assert_eq!(fs::read_dir(&library).unwrap().count(), 0);
        let prepared = reader.prepare(&second, &library, &stop).unwrap();
        let committed = prepared
            .commit("Restored", Path::new("bin/game.exe"))
            .unwrap();
        assert!(committed.directory().join("empty").is_dir());
        assert_eq!(
            fs::read(committed.directory().join("data.dat")).unwrap(),
            b"asset"
        );
        assert_eq!(fs::read(committed.entrypoint()).unwrap(), b"MZgame");
        committed.finish_registration().unwrap();
        f.seek(SeekFrom::End(-50)).unwrap();
        f.write_all(&[255]).unwrap();
        assert!(Reader::<Vec<String>>::open(&path).is_err());
    }
    #[test]
    fn large_sparse_inputs_are_counted_in_full_and_can_be_cancelled_early() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = Repository::open(root.join("repo")).unwrap();
        let src = root.join("game");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.exe"), b"MZ").unwrap();
        File::create(src.join("world.dat"))
            .unwrap()
            .set_len(5u64 << 30)
            .unwrap();
        let flag = AtomicBool::new(false);
        let tree = Tree::scan(&src, &flag).unwrap();
        let path = root.join("library.maltlib");
        let hash = "f".repeat(64);
        let trees = [(hash.as_str(), &tree)];
        let mut plan = Output::review(&path, &repo, &(), &trees, &[]).unwrap();
        assert!(plan.estimate > 5u64 << 30);
        plan.fat = true;
        assert!(plan.exceeds_file_limit() && !plan.fits());
        assert!(
            plan.export(&repo, &(), &trees, &[], &flag, |_| panic!())
                .is_err()
        );
        plan.fat = false;
        if plan.fits() {
            let mut progress = 0;
            let err = plan
                .export(&repo, &(), &trees, &[], &flag, |n| {
                    progress = n;
                    if n >= 1 << 20 {
                        flag.store(true, Ordering::Relaxed);
                    }
                })
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::Interrupted);
            assert!((1 << 20..2 << 20).contains(&progress));
        }
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn cancelled_mutated_or_overlapping_exports_never_publish() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().canonicalize().unwrap();
        let repo = Repository::open(base.join("repo")).unwrap();
        let src = base.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("game.exe"), b"MZhello").unwrap();
        let flag = AtomicBool::new(false);
        let tree = Tree::scan(&src, &flag).unwrap();
        let key = "d".repeat(64);
        let trees = [(key.as_str(), &tree)];
        let path = base.join("out");
        assert!(Output::review(&src.join("out"), &repo, &(), &trees, &[]).is_err());
        let mut plan = Output::review(&path, &repo, &(), &trees, &[]).unwrap();
        plan.fat = true;
        let estimate = plan.estimate;
        plan.estimate = 1 << 32;
        assert!(plan.exceeds_file_limit() && !plan.fits());
        plan.estimate = estimate;
        plan.fat = false;
        plan.available = plan.estimate;
        assert!(!plan.fits());
        let run = || {
            plan.export(&repo, &(), &trees, &[], &flag, |_| {
                flag.store(true, Ordering::Relaxed)
            })
        };
        assert_eq!(run().unwrap_err().kind(), io::ErrorKind::Interrupted);
        flag.store(false, Ordering::Relaxed);
        fs::write(src.join("game.exe"), b"MZnew").unwrap();
        assert!(run().is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&base).unwrap().count(), 2);
        symlink(src.join("game.exe"), src.join("alias")).unwrap();
        assert!(Tree::scan(&src, &flag).is_err());
    }
}
