//! The uncompressed tree member of a library migration. Paths are never used
//! directly as output names. Reuse the ZIP installer's manifest and staging.
use super::*;
use sha2::{Digest, Sha256};

const MAX_TABLE: u64 = 32 << 20;

#[derive(PartialEq, Eq)]
pub struct Tree {
    path: PathBuf,
    root: (u64, u64),
    inventory: [u8; 32],
    size: u64,
}

impl Tree {
    /// Scan without reading game payloads. Pin the reviewed inventory for export.
    pub fn scan(path: &Path, cancel: &AtomicBool) -> io::Result<Self> {
        let source = Root::open(path)?;
        if path != source.path {
            return Err(invalid("noncanonical game root"));
        }
        // Keep one short fingerprint per reviewed game, even for collections
        // with millions of small files. Re-scan selected trees before writing.
        Ok(Self::inspect(&source, cancel)?.0)
    }

    fn inspect(source: &Root, cancel: &AtomicBool) -> io::Result<(Self, Manifest, Vec<u8>)> {
        let mut manifest = Manifest::default();
        scan_directory(source, &source.fd, "", &mut manifest, cancel, None)?;
        let mut exe = false;
        let mut table = vec![];
        let mut inventory = Sha256::new();
        for n in manifest.by_fold.values() {
            if !exe && n.origin.is_some() && is_exe_name(Path::new(&n.path)) {
                exe = valid_entrypoint(&source.fd, &n.path)?;
            }
            serde_json::to_writer(&mut inventory, &(&n.path, &n.identity))?;
            table.push((&n.path, n.origin.map(|_| n.size)));
        }
        let table = serde_json::to_vec(&table)?;
        if !exe || table.len() as u64 > MAX_TABLE {
            return Err(invalid("game lacks an executable or has too many paths"));
        }
        let m = source.fd.metadata()?;
        source.verify()?;
        Ok((
            Self {
                path: source.path.clone(),
                root: (m.dev(), m.ino()),
                inventory: inventory.finalize().into(),
                size: manifest.bytes + table.len() as u64 + 8,
            },
            manifest,
            table,
        ))
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn bytes(&self) -> u64 {
        self.size
    }
    pub(crate) fn write(
        &self,
        out: &mut File,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> io::Result<String> {
        let src = Root::open(&self.path)?;
        let check = || {
            let (now, manifest, table) = Self::inspect(&src, cancel)?;
            if &now != self {
                return Err(invalid("game changed after review"));
            }
            Ok((manifest, table))
        };
        let (manifest, table) = check()?;
        let mut hash = Sha256::new();
        let mut write = |bytes: &[u8]| -> io::Result<()> {
            stopped(cancel)?;
            out.write_all(bytes)?;
            hash.update(bytes);
            progress(bytes.len() as u64);
            Ok(())
        };
        write(&(table.len() as u64).to_le_bytes())?;
        write(&table)?;
        let mut buf = vec![0; 512 * 1024];
        for n in manifest.by_fold.values().filter(|n| n.origin.is_some()) {
            let mut f = open_relative(&src.fd, &n.path)?;
            let matches = |m: &fs::Metadata| {
                m.is_file() && m.nlink() == 1 && n.identity.as_ref() == Some(&Fingerprint::from(m))
            };
            if !matches(&f.metadata()?) {
                return Err(invalid("game file changed"));
            }
            let mut left = n.size;
            while left > 0 {
                let take = left.min(buf.len() as u64) as usize;
                f.read_exact(&mut buf[..take])?;
                write(&buf[..take])?;
                left -= take as u64;
            }
            if !matches(&f.metadata()?) {
                return Err(invalid("game file changed"));
            }
        }
        check()?;
        Ok(format!("{:x}", hash.finalize()))
    }
}

#[allow(dead_code)]
pub(crate) fn prepare(
    input: impl Read,
    size: u64,
    root: &Path,
    cancel: &AtomicBool,
) -> io::Result<PreparedInstall> {
    prepare_with_budget(input, size, root, cancel, &mut super::StandaloneBudget)
}

pub(crate) fn prepare_with_budget(
    mut input: impl Read,
    size: u64,
    root: &Path,
    cancel: &AtomicBool,
    budget: &mut impl StagingBudget,
) -> io::Result<PreparedInstall> {
    let mut len = [0; 8];
    input.read_exact(&mut len)?;
    let len = u64::from_le_bytes(len);
    if len > MAX_TABLE || len + 8 > size {
        return Err(invalid("invalid tree table length"));
    }
    let mut table = vec![0; len as usize];
    input.read_exact(&mut table)?;
    let rows: Vec<(String, Option<u64>)> = serde_json::from_slice(&table)?;
    if rows.len() > MAX_ENTRIES {
        return Err(invalid("invalid tree count"));
    }
    let mut manifest = Manifest::default();
    for (path, bytes) in &rows {
        manifest.insert(
            path,
            bytes.unwrap_or_default(),
            bytes.map(|_| Origin::Directory),
            None,
        )?;
    }
    if manifest.bytes + len + 8 != size
        || rows.len() != manifest.by_fold.len()
        || !manifest
            .by_fold
            .values()
            .zip(rows)
            .all(|(n, (path, bytes))| n.path == path && bytes == n.origin.map(|_| n.size))
    {
        return Err(invalid("inconsistent tree inventory"));
    }
    extract(manifest, Root::open(root)?, cancel, budget, |n, out| {
        copy_exact(&mut (&mut input).take(n.size), out, n.size, cancel)
    })
}
