//! Machine-local job metadata. No provider sessions or signed URLs can be stored here.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Downloading,
    Paused,
    Cancelled,
    NeedsLogin,
    LowSpace,
    SourceChanged,
    IncompleteVolumes,
    DownloadFailed(DownloadFailure),
    AwaitingReview,
    Installing,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DownloadFailure {
    Connection,
    Provider,
    Integrity,
    Local,
    Destination,
    RateLimited { retry_after: u64 },
}

impl Phase {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Complete | Self::Cancelled)
    }

    pub(crate) fn cancellable_download(self) -> bool {
        matches!(self, Self::Downloading | Self::Paused | Self::NeedsLogin | Self::LowSpace
            | Self::SourceChanged | Self::IncompleteVolumes | Self::DownloadFailed(_))
    }

    pub(crate) fn explicit_retry(self) -> bool {
        matches!(self, Self::NeedsLogin | Self::LowSpace | Self::DownloadFailed(_))
    }

    pub(crate) fn download_retry_allowed(self, now: u64) -> bool {
        match self {
            Self::SourceChanged | Self::IncompleteVolumes | Self::DownloadFailed(DownloadFailure::Integrity) => false,
            Self::DownloadFailed(DownloadFailure::RateLimited { retry_after }) => now >= retry_after,
            _ => true,
        }
    }
}

/// At this boundary an error came from a read-only provider operation, not
/// from writing the caller's disk. Never persist provider text or credentials.
pub(crate) fn source_failure(e: &io::Error) -> Phase {
    if let Some(issue) = e.get_ref().and_then(|inner|
        inner.downcast_ref::<maltoria_saves::remote::cloud::TokenUnavailable>())
        && let Some(mapped) = super::provider_http_error(issue.status,issue.retry_after)
        && let Some(phase) = super::download_issue_phase(&mapped) {
        return phase;
    }
    if let Some(phase) = super::download_issue_phase(e) {
        return phase;
    }
    if super::is_incomplete_volumes(e) {
        return Phase::IncompleteVolumes;
    }
    if super::google_drive::binding_changed(e) {
        return Phase::SourceChanged;
    }
    if maltoria_saves::remote::cloud::persist::needs_reauthorization(e)
        || e.kind() == io::ErrorKind::PermissionDenied {
        return Phase::NeedsLogin;
    }
    use io::ErrorKind::*;
    match e.kind() {
        TimedOut | ConnectionAborted | ConnectionRefused | ConnectionReset
        | NetworkDown | NetworkUnreachable | HostUnreachable | NotConnected | UnexpectedEof
        => Phase::DownloadFailed(DownloadFailure::Connection),
        _ => Phase::DownloadFailed(DownloadFailure::Provider),
    }
}

pub(crate) fn download_failure(e: &io::Error) -> Phase {
    if super::is_incomplete_volumes(e) {
        Phase::IncompleteVolumes
    } else if e.kind() == io::ErrorKind::StorageFull {
        Phase::LowSpace
    } else {
        super::download_issue_phase(e).unwrap_or(Phase::DownloadFailed(DownloadFailure::Local))
    }
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Cleanup {
    #[default]
    // Older builds wrote Auto without asking. Those journals require a choice.
    #[serde(alias = "Auto")]
    Ask,
    Keep,
    #[serde(rename = "AutoApproved")]
    Auto,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Job {
    pub id: Uuid,
    pub key: String,
    pub title: String,
    pub cloud_work: Option<Uuid>,
    pub container: PathBuf,
    pub destination: Option<PathBuf>,
    pub cleanup: Cleanup,
    pub binding: Binding,
    pub client: Option<String>,
    pub phase: Phase,
    /// Last observed admission shortfall. Cleared on every new attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_shortfall: Option<super::space_budget::SpaceShortfall>,
    #[serde(default)]
    pub cleanup_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_output: Option<maltoria_saves::archive_install::external::ImportedOutput>,
    /// Changes whenever the same job transitions, including an explicit retry.
    /// Old records fall back to their stable ID until the first transition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_epoch: Option<Uuid>,
    /// Original bound manifest opener. Missing on older task records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_entry: Option<usize>,
    container_node: (u64, u64),
    destination_node: Option<(u64, u64)>,
}
impl Job {
    pub(crate) fn extraction_nodes(&self) -> Option<((u64, u64), (u64, u64))> {
        Some((self.container_node, self.destination_node?))
    }

    pub(crate) fn new(
        key: String,
        title: String,
        cloud_work: Option<Uuid>,
        container: PathBuf,
        container_node: (u64, u64),
        destination: Option<InstallApproval>,
        cleanup: Cleanup,
        binding: Binding,
        client: Option<String>,
    ) -> io::Result<Self> {
        if container_identity(&container)? != container_node {
            return Err(invalid("approved install container changed"));
        }
        if let Some(target) = &destination {
            if target.container != container || target.container_node != container_node {
                return Err(invalid(
                    "installation destination belongs to a different container",
                ));
            }
            target.check()?;
        }
        let job = Self {
            id: Uuid::new_v4(),
            key,
            title,
            cloud_work,
            container_node,
            destination_node: destination.as_ref().map(|a| a.library_node),
            container,
            destination: destination.map(|a| a.library),
            cleanup,
            binding,
            client,
            phase: Phase::Downloading,
            space_shortfall: None,
            cleanup_pending: false,
            imported_output: None,
            action_epoch: None,
            group_entry:None,
        };
        job.validate()?;
        Ok(job)
    }

    pub(crate) fn needs_cleanup(&self) -> bool {
        self.phase == Phase::Complete && self.cleanup_pending && self.cleanup != Cleanup::Keep
    }
    fn validate(&self) -> io::Result<()> {
        self.binding.verify()?;
        if let Some(entry)=self.group_entry { self.binding.group_entry(Some(entry))?; }
        if !digest(&self.key)
            || self.id.get_version_num() != 4
            || self.action_epoch.is_some_and(|id| id.get_version_num() != 4)
            || self.title.trim().is_empty()
            || self.title.len() > 4096
            || self.title.chars().any(char::is_control)
            || !self.container.is_absolute()
            || self.destination.as_ref().is_some_and(|p| !p.is_absolute())
            || self.destination.is_some() != self.destination_node.is_some()
            || self.client.as_deref().is_some_and(|x| !digest(x))
            || self.binding.objects().iter().any(|o| {
                [&o.account, &o.drive, &o.item, &o.revision]
                    .iter()
                    .any(|s| s.contains("://"))
            })
        {
            return Err(invalid("invalid download job"));
        }
        Ok(())
    }

    pub(crate) fn matches(
        &self,
        key: &str,
        binding: &Binding,
        container: &Path,
        work: Option<Uuid>,
    ) -> bool {
        self.key == key
            && self.cloud_work == work
            && self.container == container
            && self.binding.id == binding.id
            && self.binding.objects == binding.objects
            && container_identity(container).ok() == Some(self.container_node)
    }

    pub(crate) fn can_auto_clean(&self) -> bool {
        self.needs_cleanup() && self.cleanup == Cleanup::Auto
            && self.binding.group_entry(self.group_entry).is_ok()
            && self.destination_valid()
            && container_identity(&self.container).ok() == Some(self.container_node)
    }

    pub(crate) fn can_auto_resume(&self) -> bool {
        self.phase == Phase::Downloading
            && self.client.is_some()
            && self.binding.group_entry(self.group_entry).is_ok()
            && self.destination_valid()
            && container_identity(&self.container).ok() == Some(self.container_node)
    }

    pub(crate) fn transition(&mut self, phase: Phase) -> io::Result<()> {
        // Only an explicit subsequent start can reactivate a cancelled job.
        if self.phase == Phase::Cancelled && phase != Phase::Cancelled {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.set_phase(phase);
        Ok(())
    }

    pub(crate) fn action_epoch(&self) -> Uuid {
        self.action_epoch.unwrap_or(self.id)
    }

    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.space_shortfall = None;
        self.action_epoch = Some(Uuid::new_v4());
    }

    pub(crate) fn start_download(&mut self) -> io::Result<()> {
        if !self.phase.download_retry_allowed(unix_now()) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // Unlike an implicit transition, a new explicit user action may
        // reactivate a cancelled job. Its old buttons still become stale.
        self.set_phase(Phase::Downloading);
        Ok(())
    }

    pub(crate) fn approved_install(&self, library: &Path) -> io::Result<InstallApproval> {
        if self.destination.as_deref() != Some(library) {
            return Err(invalid("choose the installation destination again"));
        }
        let approved = InstallApproval {
            container: self.container.clone(),
            library: library.into(),
            container_node: self.container_node,
            library_node: self
                .destination_node
                .ok_or_else(|| invalid("no approved installation directory"))?,
        };
        approved.check()?;
        Ok(approved)
    }

    pub(crate) fn destination(&mut self, approval: &InstallApproval) -> io::Result<()> {
        if approval.container != self.container || approval.container_node != self.container_node {
            return Err(invalid("approved install container changed"));
        }
        approval.check()?;
        self.destination_node = Some(approval.library_node);
        self.destination = Some(approval.library.clone());
        Ok(())
    }
    pub(crate) fn destination_valid(&self) -> bool {
        match (&self.destination, self.destination_node) {
            (None, None) => true,
            (Some(p), Some(id)) => container_identity(p).ok() == Some(id),
            _ => false,
        }
    }
    fn normalize_legacy_group_entry(&mut self) {
        self.binding.normalize_legacy_group_selection();
        let Some(entry) = self.group_entry else {
            return;
        };
        let Ok(groups) = self.binding.groups() else {
            return;
        };
        if groups.iter().any(|g| g.members.contains(&entry)
            && !self.binding.group_allows_download(g)) {
            self.group_entry = None;
            if !self.phase.is_terminal() && self.phase != Phase::Installing {
                self.phase = Phase::IncompleteVolumes;
            }
            return;
        }
        if groups.iter().any(|g| g.entry == entry) {
            return;
        }
        if let Some(group) = groups.iter().find(|g| g.members.contains(&entry)) {
            self.group_entry = Some(group.entry);
        }
    }
}
fn directory(data: &Path) -> io::Result<PathBuf> {
    dir_safe(data)?;
    let dir = data.join("download-jobs-v1");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => File::open(data)?.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    dir_safe(&dir)?;
    Ok(dir)
}
pub(crate) fn load(data: &Path, key: &str) -> io::Result<Option<Job>> {
    if !digest(key) {
        return Err(invalid("invalid download work identity"));
    }
    let mut value = read_json::<Job>(&directory(data)?.join(format!("{key}.json")), 1024 * 1024)?;
    if let Some(job) = value.as_mut() {
        job.normalize_legacy_group_entry();
        job.validate()?;
        if job.key != key {
            return Err(invalid("wrong download work key"));
        }
    }
    Ok(value)
}
pub(crate) fn pending(data: &Path) -> io::Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for e in fs::read_dir(directory(data)?)?.take(16384) {
        let path = e?.path();
        if path.extension().is_some_and(|e| e == "json")
            && let Some(key) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| digest(s))
            && let Ok(Some(job)) = load(data, key)
            && (!job.phase.is_terminal() || job.needs_cleanup())
        {
            jobs.push(job);
        }
    }
    jobs.sort_by_cached_key(|j| (!j.can_auto_resume(), j.id));
    Ok(jobs)
}

/// Exclusive sweep over all idle jobs, skipping malformed individual `.json`
/// records gracefully while reporting how many corrupt job files were skipped.
pub(crate) fn with_idle_jobs_report<T>(
    data: &Path,
    sweep: impl FnOnce(Vec<Job>, usize) -> io::Result<T>,
) -> io::Result<T> {
    let dir = directory(data)?;
    let guard = File::open(&dir)?;
    guard.try_lock().map_err(io::Error::from)?;
    let mut jobs = Vec::new();
    let mut skipped_malformed = 0usize;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json")
            && let Some(key) = path.file_stem().and_then(|s| s.to_str()).filter(|s| digest(s))
        {
            match load(data, key) {
                Ok(Some(job)) => {
                    if !job.phase.is_terminal() || job.needs_cleanup() {
                        jobs.push(job);
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    skipped_malformed += 1;
                    eprintln!("[cloud-archive] skipping malformed download job record {key}.json during sweep");
                }
            }
        }
    }
    sweep(jobs, skipped_malformed)
}

// Unlike the bounded, best-effort sidebar scan, a destructive sweep holds the
// directory lock across all recoverable jobs. Malformed individual job records
// are skipped gracefully instead of aborting the entire sweep all-or-nothing.
pub(crate) fn with_idle_jobs<T>(
    data: &Path,
    sweep: impl FnOnce(Vec<Job>) -> io::Result<T>,
) -> io::Result<T> {
    with_idle_jobs_report(data, |jobs, _| sweep(jobs))
}

pub(crate) struct Lease {
    dir: PathBuf,
    key: String,
    _sweep_guard: File,
    _lock: File,
}
impl Lease {
    pub(crate) fn acquire(data: &Path, key: &str) -> io::Result<Self> {
        if !digest(key) {
            return Err(invalid("invalid download work identity"));
        }
        let dir = directory(data)?;
        // Independent jobs can coexist, but none may start during a sweep.
        let sweep_guard = File::open(&dir)?;
        sweep_guard.try_lock_shared().map_err(io::Error::from)?;
        let path = dir.join(format!("{key}.lock"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let m = lock.metadata()?;
        if !m.is_file()
            || m.nlink() != 1
            || m.permissions().mode() & 0o077 != 0
            || !same_node(&m, &fs::symlink_metadata(path)?)
        {
            return Err(invalid("invalid job lock"));
        }
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            dir,
            key: key.into(),
            _sweep_guard: sweep_guard,
            _lock: lock,
        })
    }
    pub(crate) fn save(&self, j: &Job) -> io::Result<()> {
        j.validate()?;
        if j.key != self.key {
            return Err(invalid("different download work"));
        }
        dir_safe(&self.dir)?;
        atomic_json(&self.dir.join(format!("{}.json", self.key)), j)
    }
    /// User-facing Cancel uses the same leased routine from the sidebar and
    /// the details sheet. A stale snapshot is not authority to cancel a retry.
    pub(crate) fn cancel_download(&self, data: &Path, expected_epoch: Uuid) -> io::Result<Option<Job>> {
        let Some(mut job) = load(data, &self.key)?.filter(|job|
            job.action_epoch() == expected_epoch && job.phase.cancellable_download())
        else {
            return Ok(None);
        };
        job.transition(Phase::Cancelled)?;
        self.save(&job)?;
        Ok(Some(job))
    }

    pub(crate) fn cancel_pending(&self, data: &Path) -> io::Result<()> {
        if let Some(mut job) = load(data, &self.key)? {
            match job.phase {
                Phase::Installing => return Err(invalid("registration must be resolved first")),
                Phase::Complete if job.needs_cleanup() => {
                    job.cleanup_pending = false;
                    self.save(&job)?;
                }
                Phase::Complete | Phase::Cancelled => (),
                _ => {
                    job.transition(Phase::Cancelled)?;
                    self.save(&job)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn fixture() -> (Vec<u8>, Binding) {
        let mut bytes = vec![42; CHUNK as usize + 37];
        bytes[..4].copy_from_slice(b"PK\x03\x04");
        let obj = RemoteObject {
            provider: Provider::GoogleDrive,
            account: "fixture-user".into(),
            drive: "drive".into(),
            item: "file".into(),
            revision: "one".into(),
            name: "fixture.zip".into(),
            length: bytes.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(&bytes))),
            quick_xor: None,
            parent_key: Some("a".repeat(64)),
        };
        (bytes, Binding::new(vec![obj]).unwrap())
    }
    fn key() -> String {
        "a".repeat(64)
    }
    fn job(root: &Path, binding: Binding) -> Job {
        Job::new(
            key(),
            "Fixture".into(),
            None,
            root.into(),
            container_identity(root).unwrap(),
            Some(InstallApproval::capture(root, root).unwrap()),
            Cleanup::Keep,
            binding,
            Some("b".repeat(64)),
        )
        .unwrap()
    }
    fn restart_fixture() -> (Vec<Vec<u8>>, Binding) {
        let (middle, base) = fixture();
        let smaller = b"PKsynthetic fixture".to_vec();
        let bytes = vec![smaller.clone(), middle, smaller];
        let binding = Binding::new(
            bytes
                .iter()
                .enumerate()
                .map(|(i, data)| {
                    let mut object = base.objects()[0].clone();
                    object.name = format!("fixture.zip.{:03}", i + 1);
                    object.item = format!("{i}");
                    object.length = data.len() as u64;
                    object.sha256 = Some(format!("{:x}", Sha256::digest(data)));
                    object
                })
                .collect(),
        )
        .unwrap();
        (bytes, binding)
    }
    struct Source {
        bytes: Vec<Vec<u8>>,
        resumed: bool,
        requests: std::sync::Mutex<Vec<(usize, Range<u64>)>>,
    }
    impl ArchiveSource for Source {
        fn refresh(&self, o: &RemoteObject) -> io::Result<RemoteObject> {
            Ok(o.clone())
        }
        fn read_range(&self, o: &RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
            let file = o.item.parse::<usize>().unwrap();
            if self.resumed {
                assert!(file > 0, "cached first archive was requested again");
                if file == 1 {
                    assert!(r.start >= CHUNK, "retransferred a verified chunk");
                }
            }
            self.requests.lock().unwrap().push((file, r.clone()));
            Ok(self.bytes[file][r.start as usize..r.end as usize].to_vec())
        }
    }
    #[test]
    fn subprocess_worker() {
        let Some(root) = std::env::var_os("MALTORIA_DOWNLOAD_STATE_TEST_DIR") else {
            return;
        };
        let root = PathBuf::from(root);
        let lease = Lease::acquire(&root, &key()).unwrap();
        let (bytes, binding) = restart_fixture();
        let mut j = load(&root, &key())
            .unwrap()
            .unwrap_or_else(|| job(&root, binding));
        let first = std::env::var_os("MALTORIA_DOWNLOAD_STATE_TEST_RESUME").is_none();
        assert_eq!(j.phase, Phase::Downloading);
        lease.save(&j).unwrap();
        let first_len = bytes[0].len() as u64;
        let third_len = bytes[2].len() as u64;
        let source = Source {
            bytes,
            resumed: !first,
            requests: Default::default(),
        };
        let mut events = Vec::new();
        let batch = download_with_progress(
            &root.join("downloads"),
            &j.binding,
            &source,
            &AtomicBool::new(false),
            |progress| {
                if first
                    && progress
                        .parts
                        .first()
                        .is_some_and(|p| p.phase == PartPhase::Done)
                    && progress
                        .parts
                        .get(1)
                        .is_some_and(|p| p.verified == CHUNK && p.phase == PartPhase::Downloading)
                {
                    std::process::exit(0);
                }
                events.push(progress);
            },
        )
        .unwrap();
        let resumed_part1 = events
            .iter()
            .find(|p| {
                p.parts
                    .get(1)
                    .is_some_and(|part| part.phase == PartPhase::Downloading && part.verified == CHUNK)
            })
            .unwrap();
        assert!(resumed_part1.verified >= CHUNK);
        let requests = source.requests.lock().unwrap();
        assert!(requests.contains(&(1, CHUNK..CHUNK + 37)));
        assert!(requests.iter().all(|(file, _)| *file != 0));
        if let Some((_, range)) = requests.iter().find(|(file, _)| *file == 2) {
            assert_eq!(*range, 0..third_len);
        }
        assert_eq!(events.last().unwrap().active, None);
        assert_eq!(events.last().unwrap().verified, first_len + CHUNK + 37 + third_len);
        assert_eq!(batch.opening_entries().unwrap().len(), 1);
        j.transition(Phase::AwaitingReview).unwrap();
        lease.save(&j).unwrap();
    }
    fn root() -> PathBuf {
        let p = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-job-test-{}", Uuid::new_v4()));
        owned_directory(&p).unwrap();
        p
    }
    #[test]
    fn extraction_sweep_excludes_live_leases_and_skips_malformed_job_files() {
        let data = root();
        let task = job(&data, fixture().1);
        let lease = Lease::acquire(&data, &key()).unwrap();
        lease.save(&task).unwrap();
        let other = "c".repeat(64);
        let concurrent = Lease::acquire(&data, &other).unwrap();
        drop(lease);
        assert_eq!(with_idle_jobs(&data, |_| Ok(())).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(concurrent);
        with_idle_jobs(&data, |jobs| {
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].id, task.id);
            assert!(matches!(Lease::acquire(&data, &other), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
            Ok(())
        }).unwrap();
        Lease::acquire(&data, &other).unwrap();
        fs::write(directory(&data).unwrap().join(format!("{other}.json")), b"{").unwrap();
        with_idle_jobs_report(&data, |jobs, skipped| {
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].id, task.id);
            assert_eq!(skipped, 1);
            Ok(())
        }).unwrap();
        with_idle_jobs(&data, |jobs| {
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].id, task.id);
            Ok(())
        }).unwrap();
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn completed_cleanup_survives_reopen_without_starting_a_download() {
        let data = root();
        let mut task = job(&data, fixture().1);
        task.cleanup = Cleanup::Ask;
        task.phase = Phase::Complete;
        task.cleanup_pending = true;
        Lease::acquire(&data, &key()).unwrap().save(&task).unwrap();
        let rows = pending(&data).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].needs_cleanup());
        assert!(!rows[0].can_auto_resume());
        assert!(!rows[0].can_auto_clean());
        // Legacy records cannot prove an intentional automatic cleanup.
        assert_eq!(serde_json::from_str::<Cleanup>(r#""Auto""#).unwrap(), Cleanup::Ask);
        assert_eq!(serde_json::from_str::<Cleanup>(r#""AutoApproved""#).unwrap(), Cleanup::Auto);
        assert_eq!(serde_json::to_string(&Cleanup::Auto).unwrap(), r#""AutoApproved""#);
        let mut auto = rows[0].clone();
        auto.cleanup = Cleanup::Auto;
        assert!(auto.can_auto_clean());
        assert!(!auto.can_auto_resume());
        auto.phase = Phase::Installing;
        assert!(!auto.can_auto_clean());
        let lease = Lease::acquire(&data, &key()).unwrap();
        lease.cancel_pending(&data).unwrap();
        assert!(pending(&data).unwrap().is_empty());
        assert_eq!(load(&data, &key()).unwrap().unwrap().phase, Phase::Complete);
        drop(lease);
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn real_process_restart_reuses_checkpoint_without_installing() {
        let p = root();
        for first in [true, false] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "cloud_archive::queue::tests::subprocess_worker"])
                .env("MALTORIA_DOWNLOAD_STATE_TEST_DIR", &p);
            if first {
                cmd.env_remove("MALTORIA_DOWNLOAD_STATE_TEST_RESUME");
            } else {
                cmd.env("MALTORIA_DOWNLOAD_STATE_TEST_RESUME", "1");
            }
            assert!(cmd.status().unwrap().success());
            assert_eq!(
                load(&p, &key()).unwrap().unwrap().phase,
                if first {
                    Phase::Downloading
                } else {
                    Phase::AwaitingReview
                }
            );
        }
        let j = load(&p, &key()).unwrap().unwrap();
        let batch =
            reopen_batch(&p.join("downloads"), &j.binding, &AtomicBool::new(false)).unwrap();
        assert_eq!(batch.opening_entries().unwrap().len(), 1);
        assert!(!p.join("registration-intents-v1").exists());
        drop(batch);
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn failed_tasks_are_durable_not_startable_and_only_the_current_epoch_can_cancel() {
        let p = root();
        let (_, binding) = fixture();
        let mut task = job(&p, binding);
        let lock = Lease::acquire(&p, &key()).unwrap();
        lock.save(&task).unwrap();
        let legacy = load(&p, &key()).unwrap().unwrap();
        assert_eq!(legacy.action_epoch(), legacy.id);
        assert!(legacy.can_auto_resume());
        task.transition(Phase::DownloadFailed(DownloadFailure::Connection)).unwrap();
        lock.save(&task).unwrap();
        let saved = pending(&p).unwrap().pop().unwrap();
        assert!(!saved.can_auto_resume());
        assert_eq!(saved.phase, Phase::DownloadFailed(DownloadFailure::Connection));
        let stale = saved.action_epoch();
        task.start_download().unwrap();
        lock.save(&task).unwrap();
        assert!(lock.cancel_download(&p, stale).unwrap().is_none());
        assert_eq!(load(&p, &key()).unwrap().unwrap().phase, Phase::Downloading);
        let cancelled = lock.cancel_download(&p, task.action_epoch()).unwrap().unwrap();
        assert_eq!(cancelled.phase, Phase::Cancelled);
        assert!(pending(&p).unwrap().is_empty());
        drop(lock);
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn provider_failure_classification_keeps_throttle_integrity_and_scope_distinct() {
        let error = |kind| io::Error::from(kind);
        assert_eq!(source_failure(&error(io::ErrorKind::TimedOut)), Phase::DownloadFailed(DownloadFailure::Connection));
        assert_eq!(source_failure(&error(io::ErrorKind::NotFound)), Phase::SourceChanged);
        assert_eq!(source_failure(&error(io::ErrorKind::PermissionDenied)), Phase::NeedsLogin);
        assert_eq!(download_failure(&error(io::ErrorKind::PermissionDenied)), Phase::DownloadFailed(DownloadFailure::Local));
        assert_eq!(download_failure(&error(io::ErrorKind::StorageFull)), Phase::LowSpace);
        let lower = unix_now() + 110;
        let Phase::DownloadFailed(DownloadFailure::RateLimited { retry_after }) =
            source_failure(&provider_http_error(429, Some(120)).unwrap()) else { panic!("expected throttle") };
        assert!(retry_after > lower);
        let rate_limit = Phase::DownloadFailed(DownloadFailure::RateLimited { retry_after });
        assert!(!rate_limit.download_retry_allowed(retry_after - 1));
        assert!(rate_limit.download_retry_allowed(retry_after));
        assert!(!Phase::DownloadFailed(DownloadFailure::Integrity).download_retry_allowed(u64::MAX));
        assert!(!Phase::SourceChanged.download_retry_allowed(u64::MAX));
    }

    #[test]
    fn new_job_cannot_reapprove_replaced_install_folder_after_selection() {
        let p = root();
        let target = p.join("target");
        fs::create_dir(&target).unwrap();
        let picked = InstallApproval::capture(&p, &target).unwrap();
        fs::rename(&target, p.join("old-target")).unwrap();
        fs::create_dir(&target).unwrap();
        let (_, binding) = fixture();
        let create = |approval: InstallApproval| {
            Job::new(
                key(),
                "Fixture".into(),
                None,
                p.clone(),
                approval.container_node,
                Some(approval),
                Cleanup::Keep,
                binding.clone(),
                None,
            )
        };
        assert!(create(picked).is_err());
        let reselected = InstallApproval::capture(&p, &target).unwrap();
        assert!(create(reselected).unwrap().destination_valid());
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn lease_and_terminal_state_protect_cancelled_jobs_and_pending_receipts() {
        let p = root();
        let (_, binding) = fixture();
        let mut j = job(&p, binding);
        let lock = Lease::acquire(&p, &key()).unwrap();
        assert!(Lease::acquire(&p, &key()).is_err());
        j.transition(Phase::Paused).unwrap();
        lock.save(&j).unwrap();
        assert!(!pending(&p).unwrap()[0].can_auto_resume());
        j.transition(Phase::Installing).unwrap();
        lock.save(&j).unwrap();
        assert!(lock.cancel_pending(&p).is_err());
        assert_eq!(load(&p, &key()).unwrap().unwrap().phase, Phase::Installing);
        j.transition(Phase::AwaitingReview).unwrap();
        lock.save(&j).unwrap();
        lock.cancel_pending(&p).unwrap();
        assert!(pending(&p).unwrap().is_empty());
        let mut cancelled = load(&p, &key()).unwrap().unwrap();
        for stale in [Phase::Downloading, Phase::Paused, Phase::AwaitingReview] {
            assert!(cancelled.transition(stale).is_err());
        }
        assert_eq!(cancelled.phase, Phase::Cancelled);
        drop(lock);
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn load_normalizes_legacy_split_rar_member_group_entry_for_unlink() {
        let p = root();
        let make_part = |name: &str, item: &str| RemoteObject {
            provider: Provider::GoogleDrive,
            account: "fixture-user".into(),
            drive: "drive".into(),
            item: item.into(),
            revision: "one".into(),
            name: name.into(),
            length: 1024,
            sha256: Some("b".repeat(64)),
            quick_xor: None,
            parent_key: Some("a".repeat(64)),
        };
        let binding = Binding::new(vec![
            make_part("Archive_part4.rar", "item-4"),
            make_part("Archive_part3.rar", "item-3"),
            make_part("Archive_part2.rar", "item-2"),
            make_part("Archive_part1.rar", "item-1"),
        ])
        .unwrap();
        let mut j = job(&p, binding);
        j.transition(Phase::Cancelled).unwrap();
        let lock = Lease::acquire(&p, &key()).unwrap();
        lock.save(&j).unwrap();

        // Simulate a pre-fix saved job whose group_entry pointed to _part3.rar (index 1).
        let path = p.join("download-jobs-v1").join(format!("{}.json", key()));
        let mut raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        raw["group_entry"] = serde_json::json!(1);
        raw["binding"]["preferred_group"] = serde_json::json!(1);
        fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();

        let loaded = load(&p, &key()).unwrap().unwrap();
        assert_eq!(loaded.phase, Phase::Cancelled);
        assert_eq!(loaded.group_entry, Some(3));
        assert_eq!(loaded.binding.preferred_group, Some(3));

        // Older Google Drive bindings also lack proof of a shared parent.
        for object in raw["binding"]["objects"].as_array_mut().unwrap() {
            object.as_object_mut().unwrap().remove("parent_key");
        }
        raw["binding"]["preferred_group"] = serde_json::json!(3);
        fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let old = load(&p, &key()).unwrap().unwrap();
        assert_eq!(old.phase, Phase::Cancelled);
        assert_eq!(old.group_entry, None);
        assert!(old.binding.group_entry(None).is_err());
        let store = super::super::BindingStore::new(p.join("bindings"));
        fs::create_dir_all(p.join("bindings")).unwrap();
        fs::set_permissions(p.join("bindings"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(p.join("bindings").join(format!("{}.json", key())),
            serde_json::to_vec(&raw["binding"]).unwrap()).unwrap();
        assert_eq!(store.load(&key()).unwrap().unwrap().preferred_group(), None);
        store.save(&key(), &loaded.binding).unwrap();
        assert_eq!(store.load(&key()).unwrap().unwrap().preferred_group(), Some(3));
        lock.cancel_pending(&p).unwrap();
        drop(lock);
        fs::remove_dir_all(p).unwrap();
    }
}
