//! Local, per-library-entry save snapshots. No game files are ever modified.
//! Each published snapshot is self-contained and readable in a file manager.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GameKey {
    pub container: String,
    pub id: String,
}

impl GameKey {
    pub fn repository(&self) -> io::Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(io::ErrorKind::NotFound)?;
        #[cfg(target_os = "macos")]
        let base = home.join("Library/Application Support/com.daydalek.Maltoria/Saves");
        #[cfg(not(target_os = "macos"))]
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
            .join("maltoria/saves");
        let mut hash = Sha256::new();
        hash.update(self.container.as_bytes());
        hash.update([0]);
        hash.update(self.id.as_bytes());
        Ok(base.join(format!("{:x}", hash.finalize())))
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Settings {
    pub folders: Vec<PathBuf>,
    pub automatic: bool,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    folders: Vec<PathBuf>,
    digest: String,
    bytes: u64,
    automatic: bool,
    created_ms: i64,
}

pub(crate) struct Snapshot {
    pub directory: PathBuf,
    pub bytes: u64,
    pub created_ms: i64,
    pub automatic: bool,
    pub readable: bool,
}

#[derive(Default)]
pub(crate) struct Report {
    pub settings: Settings,
    pub history: Vec<Snapshot>,
    pub state: Status,
}

#[derive(Default, PartialEq, Debug)]
pub(crate) enum Status {
    #[default]
    Unconfigured,
    Empty,
    Changed,
    Current,
    Created,
    Failed(Failure),
}

#[derive(PartialEq, Debug)]
pub(crate) enum Failure {
    Unsafe,
    TooLarge,
    Unstable,
    Io(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

pub(crate) enum Action {
    Inspect,
    Pin(Vec<PathBuf>),
    Unpin(PathBuf),
    Automatic(bool),
    Backup,
    Exit,
}

type Result<T> = std::result::Result<T, Failure>;

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(File::open(path)?).map_err(io::Error::other)
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.sync_all()
}

fn checked_folder(folder: &Path, repo: &Path) -> Result<PathBuf> {
    let folder = folder.canonicalize()?;
    let base = repo.parent().ok_or(Failure::Unsafe)?.canonicalize()?;
    if !folder.is_dir()
        || folder.parent().is_none()
        || folder.starts_with(&base)
        || base.starts_with(&folder)
    {
        return Err(Failure::Unsafe);
    }
    if let Some(home) = std::env::var_os("HOME").and_then(|h| PathBuf::from(h).canonicalize().ok())
        && (home.starts_with(&folder)
            || ["Documents", "Desktop", "Downloads", "Library"]
                .iter()
                .any(|p| home.join(p) == folder))
    {
        return Err(Failure::Unsafe);
    }
    Ok(folder)
}

fn configure(repo: &Path, settings: &mut Settings, action: &Action) -> Result<()> {
    let mut folders = settings.folders.clone();
    let mut automatic = settings.automatic;
    match action {
        Action::Pin(paths) => {
            for path in paths {
                let path = checked_folder(path, repo)?;
                if folders.contains(&path) {
                    continue;
                }
                if folders
                    .iter()
                    .any(|p| p.starts_with(&path) || path.starts_with(p))
                {
                    return Err(Failure::Unsafe);
                }
                folders.push(path);
            }
        }
        Action::Unpin(path) => folders.retain(|p| p != path),
        Action::Automatic(value) => automatic = *value,
        _ => return Ok(()),
    }
    let next = Settings {
        automatic: automatic && !folders.is_empty(),
        folders,
    };
    let tmp = repo.join(Uuid::new_v4().to_string());
    let result = write_json(&tmp, &next).and_then(|_| fs::rename(&tmp, repo.join("settings.json")));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    *settings = next;
    Ok(())
}

#[derive(Default, PartialEq)]
struct Tree {
    files: usize,
    items: usize,
    bytes: u64,
    digest: String,
}

// Hash relative paths as well as contents. The same walk is used to inspect,
// copy and validate the backup, including nested folders and empty directories.
fn scan(roots: &[PathBuf], backup: Option<&Path>, output: Option<&Path>) -> Result<Tree> {
    let mut tree = Tree::default();
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    for (index, root) in roots.iter().enumerate() {
        let name = format!(
            "{:02}-{}",
            index + 1,
            root.file_name().ok_or(Failure::Unsafe)?.to_string_lossy()
        );
        let start = backup.map_or_else(|| root.clone(), |dir| dir.join(&name));
        let mut stack = vec![(start, PathBuf::from(name))];
        while let Some((source, relative)) = stack.pop() {
            tree.items += 1;
            if tree.items > MAX_ITEMS {
                return Err(Failure::TooLarge);
            }
            hash.update(relative.as_os_str().as_encoded_bytes());
            hash.update([0]);
            let dest = output.map(|dir| dir.join(&relative));
            let meta = fs::symlink_metadata(&source)?;
            if meta.is_dir() {
                hash.update([0]);
                if let Some(dest) = dest {
                    fs::create_dir(dest)?;
                }
                let mut children = fs::read_dir(&source)?
                    .take(MAX_ITEMS + 1)
                    .map(|e| e.map(|e| e.file_name()))
                    .collect::<io::Result<Vec<_>>>()?;
                if children.len() + tree.items + stack.len() > MAX_ITEMS {
                    return Err(Failure::TooLarge);
                }
                // Opening the source or backup in Finder writes display metadata.
                children.retain(|name| name != ".DS_Store");
                children.sort();
                stack.extend(
                    children
                        .into_iter()
                        .map(|n| (source.join(&n), relative.join(n))),
                );
            } else if meta.is_file() {
                hash.update([1]);
                if meta.len() > MAX_BYTES - tree.bytes {
                    return Err(Failure::TooLarge);
                }
                let mut file = File::open(&source)?;
                let opened = file.metadata()?;
                if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) {
                    return Err(Failure::Unstable);
                }
                let mut target = dest.map(File::create_new).transpose()?;
                let mut content = Sha256::new();
                let mut bytes = 0;
                loop {
                    let read = std::io::Read::read(&mut file, &mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    bytes += read as u64;
                    if bytes > meta.len() {
                        return Err(Failure::Unstable);
                    }
                    content.update(&buffer[..read]);
                    if let Some(out) = &mut target {
                        out.write_all(&buffer[..read])?;
                    }
                }
                if bytes != meta.len() || file.metadata()?.modified()? != meta.modified()? {
                    return Err(Failure::Unstable);
                }
                if let Some(out) = target {
                    out.sync_all()?;
                }
                hash.update(content.finalize());
                tree.bytes += bytes;
                tree.files += 1;
            } else {
                // Never traverse links or attempt to read pipes/devices.
                return Err(Failure::Unsafe);
            }
        }
    }
    tree.digest = format!("{:x}", hash.finalize());
    Ok(tree)
}

fn history(repo: &Path) -> io::Result<Vec<Snapshot>> {
    let mut snapshots = vec![];
    for entry in fs::read_dir(repo)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry.file_name().to_string_lossy().starts_with("snapshot-")
        {
            continue;
        }
        let directory = entry.path();
        // A damaged manifest must not block access to other snapshots or
        // prevent new backups. Keep the directory available for manual recovery.
        let manifest = read_json::<Manifest>(&directory.join("manifest.json")).ok();
        let timestamp = entry
            .file_name()
            .to_string_lossy()
            .split('-')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        snapshots.push(Snapshot {
            directory,
            readable: manifest.is_some(),
            bytes: manifest.as_ref().map_or(0, |m| m.bytes),
            created_ms: manifest.as_ref().map_or(timestamp, |m| m.created_ms),
            automatic: manifest.is_some_and(|m| m.automatic),
        });
    }
    snapshots.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
    Ok(snapshots)
}

fn snapshot(repo: &Path, report: &mut Report, action: &Action) -> Result<Status> {
    let roots = &report.settings.folders;
    if roots.is_empty() {
        return Ok(Status::Unconfigured);
    }
    for root in roots {
        if checked_folder(root, repo)? != *root {
            return Err(Failure::Unsafe);
        }
    }
    let tree = scan(roots, None, None)?;
    if tree.files == 0 {
        return Ok(Status::Empty);
    }
    if let Some(last) = report.history.first().filter(|s| s.readable) {
        let manifest: Manifest = read_json(&last.directory.join("manifest.json"))?;
        if manifest.folders == *roots && manifest.digest == tree.digest {
            // A snapshot can be opened in Finder and modified outside Maltoria.
            // Only consider identical content protected if the copy still exists.
            if scan(roots, Some(&last.directory), None).is_ok_and(|other| other == tree) {
                return Ok(Status::Current);
            }
        }
    }
    if !(matches!(action, Action::Backup)
        || matches!(action, Action::Exit) && report.settings.automatic)
    {
        return Ok(Status::Changed);
    }
    let id = Uuid::new_v4();
    let tmp = repo.join(format!(".pending-{id}"));
    fs::create_dir(&tmp)?;
    let result = (|| -> Result<()> {
        if scan(roots, None, Some(&tmp))? != tree || scan(roots, None, None)? != tree {
            return Err(Failure::Unstable);
        }
        let created_ms = chrono::Utc::now().timestamp_millis();
        let automatic = matches!(action, Action::Exit);
        let manifest = Manifest {
            folders: roots.clone(),
            digest: tree.digest,
            bytes: tree.bytes,
            automatic,
            created_ms,
        };
        write_json(&tmp.join("manifest.json"), &manifest)?;
        let directory = repo.join(format!("snapshot-{created_ms}-{id}"));
        fs::rename(&tmp, &directory)?;
        report.history.insert(
            0,
            Snapshot {
                directory,
                readable: true,
                created_ms,
                bytes: tree.bytes,
                automatic,
            },
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    result?;
    Ok(Status::Created)
}

fn run(repo: &Path, action: &Action, report: &mut Report) -> Result<Status> {
    if !repo.try_exists()? && !matches!(action, Action::Pin(_)) {
        return Ok(Status::Unconfigured);
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(repo)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(repo.join(".lock"))?;
    lock.lock()?;
    report.settings = match read_json(&repo.join("settings.json")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
        other => other?,
    };
    if matches!(action, Action::Exit) && report.settings.folders.is_empty() {
        return Ok(Status::Unconfigured);
    }
    report.history = history(repo)?;
    configure(repo, &mut report.settings, action)?;
    snapshot(repo, report, action)
}

pub(crate) fn execute(repo: io::Result<PathBuf>, action: Action) -> Report {
    let mut report = Report::default();
    report.state = repo
        .map_err(Failure::from)
        .and_then(|repo| run(&repo, &action, &mut report))
        .unwrap_or_else(Status::Failed);
    report
}

// A runtime snapshot can cover multiple bottles, regardless of the selected
// sidebar item. Remember the owner at launch and ignore failed process queries.
#[derive(Default)]
pub(crate) struct Sessions(std::collections::HashMap<String, String>);

impl Sessions {
    pub fn observe(
        &mut self,
        update: &crate::runtime::RuntimeUpdate,
        mut owner: impl FnMut(&str) -> Option<String>,
    ) -> Vec<GameKey> {
        let mut ended = vec![];
        for entry in &update.entries {
            match entry.state.as_str() {
                "running" if !self.0.contains_key(&entry.id) => {
                    if let Some(container) = owner(&entry.id) {
                        self.0.insert(entry.id.clone(), container);
                    }
                }
                "idle"
                    if self
                        .0
                        .get(&entry.id)
                        .is_some_and(|c| !update.failed_queries.contains(c)) =>
                {
                    if let Some(container) = self.0.remove(&entry.id) {
                        ended.push(GameKey {
                            container,
                            id: entry.id.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
            fs::create_dir_all(root.join("game/saves/進度")).unwrap();
            Self(root.canonicalize().unwrap())
        }

        fn repo(&self) -> PathBuf {
            self.0.join("repository/game-id")
        }
        fn folder(&self) -> PathBuf {
            self.0.join("game/saves")
        }
        fn run(&self, action: Action) -> Report {
            execute(Ok(self.repo()), action)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn multi_folder_content_changes_and_unpin_preserve_history() {
        let f = Fixture::new();
        let second = f.0.join("other/saves");
        fs::create_dir_all(&second).unwrap();
        let file = f.folder().join("進度/slot1");
        fs::write(&file, b"abc").unwrap();
        fs::write(second.join("global"), b"data").unwrap();
        let pinned = f.run(Action::Pin(vec![f.folder(), second.clone(), f.folder()]));
        assert_eq!(pinned.settings.folders.len(), 2);
        assert_eq!(pinned.state, Status::Changed);
        let saved = f.run(Action::Backup);
        assert_eq!(saved.state, Status::Created);
        let first = &saved.history[0];
        assert_eq!(first.bytes, 7);
        assert_eq!(
            fs::read(first.directory.join("02-saves/global")).unwrap(),
            b"data"
        );
        assert_eq!(f.run(Action::Backup).state, Status::Current);
        fs::write(&file, b"xyz").unwrap();
        assert_eq!(f.run(Action::Inspect).state, Status::Changed);
        assert_eq!(f.run(Action::Backup).history.len(), 2);
        assert_eq!(
            fs::read(first.directory.join("01-saves/進度/slot1")).unwrap(),
            b"abc"
        );
        fs::remove_file(second.join("global")).unwrap();
        assert_eq!(f.run(Action::Inspect).state, Status::Changed);
        f.run(Action::Unpin(second));
        let unpinned = f.run(Action::Unpin(f.folder()));
        assert_eq!(unpinned.state, Status::Unconfigured);
        assert_eq!(unpinned.history.len(), 2);
        assert_eq!(fs::read(file).unwrap(), b"xyz");
    }

    #[test]
    fn auto_is_opt_in_and_never_publishes_empty_or_incomplete_backups() {
        let f = Fixture::new();
        assert_eq!(f.run(Action::Exit).state, Status::Unconfigured);
        assert!(!f.repo().exists());
        f.run(Action::Pin(vec![f.folder()]));
        assert_eq!(f.run(Action::Backup).state, Status::Empty);
        fs::write(f.folder().join("file"), b"v1").unwrap();
        let detected = f.run(Action::Exit);
        assert_eq!(detected.state, Status::Changed);
        assert!(detected.history.is_empty());
        f.run(Action::Automatic(true));
        let saved = f.run(Action::Exit);
        assert_eq!(saved.state, Status::Created);
        assert!(saved.history[0].automatic);
        assert_eq!(f.run(Action::Exit).state, Status::Current);
        fs::write(saved.history[0].directory.join("01-saves/file"), b"xx").unwrap();
        assert_eq!(f.run(Action::Inspect).state, Status::Changed);
        assert_eq!(f.run(Action::Exit).history.len(), 2);
        fs::remove_dir_all(f.folder()).unwrap();
        let missing = f.run(Action::Exit);
        assert!(matches!(missing.state, Status::Failed(Failure::Io(_))));
        assert_eq!(missing.history.len(), 2);
    }

    #[test]
    fn damaged_manifest_does_not_block_future_snapshots() {
        let f = Fixture::new();
        f.run(Action::Pin(vec![f.folder()]));
        fs::write(f.folder().join("slot"), b"progress").unwrap();
        let saved = f.run(Action::Backup);
        let directory = &saved.history[0].directory;
        fs::write(directory.join("manifest.json"), b"{").unwrap();
        let report = f.run(Action::Inspect);
        assert!(!report.history[0].readable);
        assert_eq!(report.state, Status::Changed);
        assert_eq!(f.run(Action::Backup).history.len(), 2);
        assert_eq!(
            fs::read(directory.join("01-saves/slot")).unwrap(),
            b"progress"
        );
    }

    #[test]
    fn rejects_recursive_roots_links_and_oversized_files() {
        let f = Fixture::new();
        for path in [f.0.clone(), f.repo()] {
            assert_eq!(
                f.run(Action::Pin(vec![path])).state,
                Status::Failed(Failure::Unsafe)
            );
        }
        f.run(Action::Pin(vec![f.folder()]));
        assert_eq!(
            f.run(Action::Pin(vec![f.folder().join("進度")])).state,
            Status::Failed(Failure::Unsafe)
        );
        let link = f.folder().join("link");
        symlink(&f.0, &link).unwrap();
        assert_eq!(f.run(Action::Backup).state, Status::Failed(Failure::Unsafe));
        fs::remove_file(link).unwrap();
        File::create(f.folder().join("too-big"))
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        let result = f.run(Action::Backup);
        assert_eq!(result.state, Status::Failed(Failure::TooLarge));
        assert!(result.history.is_empty());
    }

    #[test]
    fn only_confirmed_running_to_idle_triggers_once_in_the_original_bottle() {
        use crate::runtime::RuntimeUpdate;
        let mut sessions = Sessions::default();
        let mut observe = |state: &str, failed: bool| {
            let mut update = RuntimeUpdate::merge(
                "another",
                vec![crate::bridge::dto::RuntimeEntryDto {
                    id: "game".into(),
                    state: state.into(),
                    capabilities: 0,
                }],
            );
            if failed {
                update.failed_queries.push("owner".into());
            }
            sessions.observe(&update, |_| Some("owner".into()))
        };
        assert!(observe("launching", false).is_empty());
        assert!(observe("idle", false).is_empty());
        assert!(observe("running", false).is_empty());
        assert!(observe("idle", true).is_empty());
        assert_eq!(
            observe("idle", false),
            vec![GameKey {
                container: "owner".into(),
                id: "game".into()
            }]
        );
        assert!(observe("idle", false).is_empty());
    }
}
