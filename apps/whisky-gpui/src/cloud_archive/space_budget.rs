//! In-process promises for bytes not yet written, keyed by filesystem device.
//! This is admission control, not an OS allocation: external writes can still
//! reduce free space between a recheck and a write.
use maltoria_saves::archive_install::StagingBudget;
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const MARGIN: u64 = 16 << 20;

pub(crate) struct DiskBudget {
    ledger: Mutex<Ledger>,
    changed: smol::channel::Sender<()>,
    events: smol::channel::Receiver<()>,
    #[cfg(test)]
    available_limit: Option<u64>,
}

impl Default for DiskBudget {
    fn default() -> Self {
        let (changed, events) = smol::channel::bounded(1);
        Self {
            ledger: Mutex::new(Ledger::default()),
            changed,
            events,
            #[cfg(test)]
            available_limit: None,
        }
    }
}

#[derive(Default)]
struct Ledger {
    downloads: BTreeMap<Uuid, DownloadPromise>,
    installs: BTreeMap<Uuid, StagePromise>,
    revisions: BTreeMap<u64, u64>,
}

struct DownloadPromise {
    device: u64,
    remaining: u64,
    writing: Option<u64>,
    part_writes: BTreeMap<usize, u64>,
}

impl DownloadPromise {
    fn total_writing(&self) -> u64 {
        self.part_writes
            .values()
            .copied()
            .fold(self.writing.unwrap_or(0), u64::saturating_add)
    }
}

struct StagePromise {
    device: u64,
    payload: u64,
    overhead: u64,
    writing: Option<u64>,
}

/// Structured byte shortfall attached to `io::ErrorKind::StorageFull` (and
/// optionally to `CapacityWait` / `SpacePromised`) so UI surfaces can display
/// exact needed vs available disk space without guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SpaceShortfall {
    pub required: u64,
    pub available: u64,
}

impl SpaceShortfall {
    pub(crate) fn missing(self) -> u64 {
        self.required.saturating_sub(self.available)
    }
}

impl std::fmt::Display for SpaceShortfall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "insufficient archive space (required {} bytes, available {} bytes)",
            self.required, self.available
        )
    }
}
impl std::error::Error for SpaceShortfall {}

fn full() -> io::Error {
    io::Error::new(io::ErrorKind::StorageFull, "insufficient archive space")
}

pub(crate) fn shortfall_error(required: u64, available: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::StorageFull,
        SpaceShortfall {
            required,
            available,
        },
    )
}

pub(crate) fn space_shortfall(err: &io::Error) -> Option<SpaceShortfall> {
    if let Some(shortfall) = err.get_ref()?.downcast_ref::<SpaceShortfall>() {
        return Some(*shortfall);
    }
    if let Some(wait) = err.get_ref()?.downcast_ref::<CapacityWait>() {
        return wait.shortfall;
    }
    if let Some(promised) = err.get_ref()?.downcast_ref::<SpacePromised>() {
        return promised.0;
    }
    None
}

/// Enough raw space for this stage alone, but some of it is already promised.
#[derive(Debug)]
struct SpacePromised(Option<SpaceShortfall>);

impl std::fmt::Display for SpacePromised {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("archive staging space already promised to another operation")
    }
}
impl std::error::Error for SpacePromised {}

pub(crate) fn stage_waiting_for_space(err: &io::Error) -> bool {
    err.get_ref().is_some_and(|inner| inner.is::<SpacePromised>())
}

/// This transfer fits raw space, but cannot take space already promised
/// on its volume. The observation is scoped to that volume's revision.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CapacityWait {
    device: u64,
    revision: u64,
    shortfall: Option<SpaceShortfall>,
}

impl CapacityWait {
    pub(crate) fn shortfall(self) -> Option<SpaceShortfall> {
        self.shortfall
    }
}

impl std::fmt::Display for CapacityWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("download is waiting for reserved space on this volume")
    }
}
impl std::error::Error for CapacityWait {}

pub(crate) fn download_waiting_for_space(err: &io::Error) -> Option<CapacityWait> {
    err.get_ref()?.downcast_ref::<CapacityWait>().copied()
}

fn unavailable() -> io::Error {
    io::Error::other("archive space budget unavailable")
}

#[derive(Clone, Copy)]
enum SpaceCheck {
    Admit,
    RecheckDownload(Uuid, Option<usize>),
}

fn check(
    state: &Ledger,
    device: u64,
    additional: u64,
    available: u64,
    check: SpaceCheck,
) -> io::Result<()> {
    let committed = state.downloads
        .iter()
        .filter(|(_, download)| download.device == device)
        .try_fold(additional, |sum, (id, download)| {
            let pending = match check {
                SpaceCheck::RecheckDownload(current, _) if id != &current => download.remaining
                    .checked_sub(download.total_writing()).ok_or_else(unavailable)?,
                SpaceCheck::RecheckDownload(current, Some(part)) if id == &current => {
                    let self_writing = download.part_writes.get(&part).copied().unwrap_or(0);
                    let peer_writing = download.total_writing().saturating_sub(self_writing);
                    download.remaining.checked_sub(peer_writing).ok_or_else(unavailable)?
                }
                _ => download.remaining,
            };
            sum.checked_add(pending).ok_or_else(full)
        })?;
    let committed = state.installs
        .values()
        .filter(|stage| stage.device == device)
        .try_fold(committed, |sum, stage| {
            let pending = match check {
                // Always charge the full outstanding promise for NEW admissions.
                SpaceCheck::Admit => stage.payload.checked_add(stage.overhead).ok_or_else(full)?,
                // Raw free space already includes some or all of an in-flight
                // file and filesystem metadata. Existing admitted downloads
                // only recheck obligations that definitely have not been written;
                // they never grant additional reservation from this estimate.
                SpaceCheck::RecheckDownload(_, _) => stage.payload
                    .checked_sub(stage.writing.unwrap_or(0)).ok_or_else(unavailable)?,
            };
            sum.checked_add(pending).ok_or_else(full)
        })?;
    check_required(committed, available)
}

fn check_required(committed: u64, available: u64) -> io::Result<()> {
    if committed != 0 {
        let required = committed.checked_add(MARGIN).ok_or_else(full)?;
        if required > available {
            return Err(shortfall_error(required, available));
        }
    }
    Ok(())
}

impl DiskBudget {
    #[cfg(test)]
    pub(crate) fn with_available_limit(available: u64) -> Self {
        Self { available_limit: Some(available), ..Self::default() }
    }

    fn note_capacity_change(&self, state: &mut Ledger, device: u64) {
        let generation = state.revisions.entry(device).or_default();
        *generation = generation.wrapping_add(1);
        // Coalesce cross-thread writes. Waiters recheck their exact volume's
        // generation, so different volumes and stale signals cannot retry them.
        let _ = self.changed.try_send(());
    }

    pub(crate) fn capacity_events(&self) -> smol::channel::Receiver<()> {
        self.events.clone()
    }

    pub(crate) fn capacity_changed(&self, wait: CapacityWait) -> bool {
        // On a poisoned ledger, let a fresh worker surface the explicit
        // accounting error rather than leave a transfer silently parked.
        self.ledger.lock().map_or(true, |ledger| {
            ledger.revisions.get(&wait.device).copied().unwrap_or(0) != wait.revision
        })
    }

    pub(crate) fn staging(self: &Arc<Self>) -> InstallBudget {
        InstallBudget {
            budget: self.clone(),
            stage: Uuid::new_v4(),
        }
    }

    /// Fast pre-hash admission check against an optimistic lower bound on
    /// remaining bytes (`min_remaining`). Returns `StorageFull` (with
    /// `SpaceShortfall`) or `WouldBlock` (`CapacityWait`) immediately so a
    /// resumed multi-GB transfer does not waste minutes hashing cached files
    /// only to park or fail right afterward.
    pub(crate) fn preflight_check(
        &self,
        device: u64,
        min_remaining: u64,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        let state = self.ledger.lock().map_err(|_| unavailable())?;
        let available = available()?;
        #[cfg(test)]
        let available = available.min(self.available_limit.unwrap_or(u64::MAX));
        check_required(min_remaining, available)?;
        if let Err(err) = check(&state, device, min_remaining, available, SpaceCheck::Admit) {
            return Err(if err.kind() == io::ErrorKind::StorageFull {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    CapacityWait {
                        device,
                        revision: state.revisions.get(&device).copied().unwrap_or(0),
                        shortfall: space_shortfall(&err),
                    },
                )
            } else {
                err
            });
        }
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn try_reserve(
        self: &Arc<Self>,
        device: u64,
        task: Uuid,
        remaining: u64,
        available: u64,
    ) -> io::Result<Permit> {
        self.try_reserve_with(device, task, remaining, || Ok(available))
    }

    /// Run the free-space probe inside the admission lock. The callback must
    /// only sample the filesystem, not call back into this budget.
    pub(crate) fn try_reserve_with(
        self: &Arc<Self>,
        device: u64,
        task: Uuid,
        remaining: u64,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<Permit> {
        let mut state = self
            .ledger
            .lock()
            .map_err(|_| unavailable())?;
        if state.downloads.contains_key(&task) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "archive space already reserved",
            ));
        }
        let available = available()?;
        #[cfg(test)]
        let available = available.min(self.available_limit.unwrap_or(u64::MAX));
        check_required(remaining, available)?;
        if let Err(err) = check(&state, device, remaining, available, SpaceCheck::Admit) {
            return Err(if err.kind() == io::ErrorKind::StorageFull {
                io::Error::new(io::ErrorKind::WouldBlock, CapacityWait {
                    device,
                    revision: state.revisions.get(&device).copied().unwrap_or(0),
                    shortfall: space_shortfall(&err),
                })
            } else {
                err
            });
        }
        state.downloads.insert(
            task,
            DownloadPromise {
                device,
                remaining,
                writing: None,
                part_writes: BTreeMap::new(),
            },
        );
        Ok(Permit {
            budget: self.clone(),
            task,
            device,
        })
    }
}

/// Non-cloneable lease. A successful reservation is uniquely owned until Drop,
/// including when its remaining byte count has reached zero.
pub(crate) struct Permit {
    budget: Arc<DiskBudget>,
    task: Uuid,
    device: u64,
}

/// RAII guard for one concurrent archive part's in-flight range write.
/// Dropping without calling `commit` rolls back the in-flight marker so
/// sibling parts and later retries never observe leaked write accounting.
pub(crate) struct PartWriteGuard<'a> {
    permit: &'a Permit,
    part: usize,
    bytes: u64,
    active: bool,
}

impl PartWriteGuard<'_> {
    pub(crate) fn commit(mut self) -> io::Result<()> {
        let mut ledger = self
            .permit
            .budget
            .ledger
            .lock()
            .map_err(|_| unavailable())?;
        let download = ledger
            .downloads
            .get_mut(&self.permit.task)
            .ok_or(io::ErrorKind::NotFound)?;
        let expected = download
            .part_writes
            .remove(&self.part)
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.active = false;
        if expected != self.bytes {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        download.remaining = download
            .remaining
            .checked_sub(self.bytes)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(())
    }
}

impl Drop for PartWriteGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut ledger = self
            .permit
            .budget
            .ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(download) = ledger.downloads.get_mut(&self.permit.task) {
            download.part_writes.remove(&self.part);
        }
    }
}

/// Per-staging operation guard. All approved payload plus metadata overhead
/// is budgeted on exactly one device, and the promise dies even on cancellation
/// or any error. The installer creates this guard before it scans source files
/// but it has no reservation until the validated staging plan is admitted.
pub(crate) struct InstallBudget {
    budget: Arc<DiskBudget>,
    stage: Uuid,
}

impl StagingBudget for InstallBudget {
    fn reserve(
        &mut self,
        device: u64,
        payload: u64,
        overhead: u64,
        available: &mut dyn FnMut() -> io::Result<u64>,
    ) -> io::Result<()> {
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        if ledger.installs.contains_key(&self.stage) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let additional = payload.checked_add(overhead).ok_or_else(full)?;
        let available = available()?;
        let required = additional.checked_add(MARGIN).ok_or_else(full)?;
        if required > available {
            return Err(shortfall_error(required, available));
        }
        if let Err(err) = check(&ledger, device, additional, available, SpaceCheck::Admit) {
            return Err(if err.kind() == io::ErrorKind::StorageFull {
                io::Error::new(io::ErrorKind::WouldBlock, SpacePromised(space_shortfall(&err)))
            } else {
                err
            });
        }
        ledger.installs.insert(self.stage, StagePromise { device, payload, overhead, writing: None });
        Ok(())
    }

    fn begin_file(&mut self, bytes: u64) -> io::Result<()> {
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        let stage = ledger.installs.get_mut(&self.stage).ok_or(io::ErrorKind::NotFound)?;
        if stage.writing.is_some() || bytes > stage.payload {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        stage.writing = Some(bytes);
        Ok(())
    }

    fn finish_file(&mut self) -> io::Result<()> {
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        let stage = ledger.installs.get_mut(&self.stage).ok_or(io::ErrorKind::NotFound)?;
        let bytes = stage.writing.take().ok_or(io::ErrorKind::InvalidInput)?;
        stage.payload = stage.payload.checked_sub(bytes).ok_or(io::ErrorKind::InvalidInput)?;
        // A completed file exchanged reserved bytes for actual writes. It
        // does not reopen admission; wake waiters once on stage release.
        Ok(())
    }
}

impl Drop for InstallBudget {
    fn drop(&mut self) {
        let mut ledger = self.budget.ledger.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(stage) = ledger.installs.remove(&self.stage) {
            self.budget.note_capacity_change(&mut ledger, stage.device);
        }
    }
}

impl Permit {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn recheck(&self, available: u64) -> io::Result<()> {
        self.recheck_with(|| Ok(available))
    }

    pub(crate) fn recheck_with(
        &self,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        self.recheck_inner(None, available)
    }

    pub(crate) fn recheck_for_part_with(
        &self,
        part: usize,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        self.recheck_inner(Some(part), available)
    }

    fn recheck_inner(
        &self,
        part: Option<usize>,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        let ledger = self
            .budget
            .ledger
            .lock()
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        let available = available()?;
        #[cfg(test)]
        let available = available.min(self.budget.available_limit.unwrap_or(u64::MAX));
        check(&ledger, self.device, 0, available, SpaceCheck::RecheckDownload(self.task, part))
    }

    /// Mark one checked range immediately before writing it. Other admitted
    /// downloads may discount this range during a recheck, but no new operation
    /// can reserve those bytes until the matching write is durable.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn begin_write(&self, bytes: u64) -> io::Result<()> {
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        let download = ledger.downloads.get_mut(&self.task).ok_or(io::ErrorKind::NotFound)?;
        let next_writing = download.total_writing().checked_add(bytes).ok_or_else(full)?;
        if download.writing.is_some() || next_writing > download.remaining {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        download.writing = Some(bytes);
        Ok(())
    }

    /// Mark one checked range for a specific archive part before writing it.
    /// Sibling parts and peer downloads may discount this in-flight write
    /// during rechecks; dropping the returned guard without `commit` rolls it back.
    pub(crate) fn begin_part_write(&self, part: usize, bytes: u64) -> io::Result<PartWriteGuard<'_>> {
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        let download = ledger.downloads.get_mut(&self.task).ok_or(io::ErrorKind::NotFound)?;
        let next_writing = download.total_writing().checked_add(bytes).ok_or_else(full)?;
        if download.part_writes.contains_key(&part) || next_writing > download.remaining {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        download.part_writes.insert(part, bytes);
        Ok(PartWriteGuard {
            permit: self,
            part,
            bytes,
            active: true,
        })
    }

    /// Expand an existing download permit when a resumed partial turned out to
    /// have fewer verified bytes than initially credited.
    pub(crate) fn expand_remaining(
        &self,
        additional: u64,
        available: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        if additional == 0 {
            return Ok(());
        }
        let mut ledger = self.budget.ledger.lock().map_err(|_| unavailable())?;
        let current = ledger.downloads.get(&self.task).ok_or(io::ErrorKind::NotFound)?;
        let new_remaining = current.remaining.checked_add(additional).ok_or_else(full)?;
        let available = available()?;
        #[cfg(test)]
        let available = available.min(self.budget.available_limit.unwrap_or(u64::MAX));
        check_required(new_remaining, available)?;
        if let Err(err) = check(&ledger, self.device, additional, available, SpaceCheck::Admit) {
            return Err(if err.kind() == io::ErrorKind::StorageFull {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    CapacityWait {
                        device: self.device,
                        revision: ledger.revisions.get(&self.device).copied().unwrap_or(0),
                        shortfall: space_shortfall(&err),
                    },
                )
            } else {
                err
            });
        }
        if let Some(download) = ledger.downloads.get_mut(&self.task) {
            download.remaining = new_remaining;
        }
        Ok(())
    }

    /// Debit only after a checked existing file or the matching written
    /// range (including its checkpoint) is durable.
    pub(crate) fn consume_written(&self, delta: u64) -> io::Result<()> {
        let mut ledger = self
            .budget
            .ledger
            .lock()
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        let download = ledger.downloads.get_mut(&self.task).ok_or(io::ErrorKind::NotFound)?;
        if download.writing.is_some_and(|bytes| bytes != delta) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let released_unused = delta > 0 && download.writing.is_none();
        let next_remaining = download.remaining.checked_sub(delta).ok_or(io::ErrorKind::InvalidInput)?;
        let peer_writing: u64 = download.part_writes.values().copied().sum();
        if next_remaining < peer_writing {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        download.remaining = next_remaining;
        download.writing = None;
        // A verified cache hit or existing prefix frees some promise without
        // new writes. An ordinary range debit does not: waking on each range
        // would repeatedly restart waiting jobs to rescan the same checkpoint.
        if released_unused {
            self.budget.note_capacity_change(&mut ledger, self.device);
        }
        Ok(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut ledger = self.budget.ledger.lock().unwrap_or_else(|p| p.into_inner());
        if ledger.downloads.remove(&self.task).is_some() {
            self.budget.note_capacity_change(&mut ledger, self.device);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DiskBudget, MARGIN, StagingBudget};
    use std::{
        io,
        sync::{Arc, Barrier},
        thread,
    };
    use uuid::Uuid;

    #[test]
    fn known_install_and_download_share_one_volume_without_overcommitting() {
        let budget = Arc::new(DiskBudget::default());
        let download = budget.try_reserve(7, Uuid::from_u128(1), 100, MARGIN + 200).unwrap();
        let mut stage = budget.staging();
        assert!(super::stage_waiting_for_space(
            &stage.reserve(7, 90, 10, &mut || Ok(MARGIN + 199)).unwrap_err()
        ));
        assert_eq!(
            stage.reserve(7, 90, 10, &mut || Ok(MARGIN + 99)).unwrap_err().kind(),
            io::ErrorKind::StorageFull,
        );
        assert!(download.recheck(MARGIN + 100).is_ok());
        stage.reserve(7, 90, 10, &mut || Ok(MARGIN + 200)).unwrap();
        assert!(stage.reserve(7, 1, 0, &mut || Ok(u64::MAX)).is_err());
        assert!(budget.try_reserve(8, Uuid::from_u128(2), 200, MARGIN + 200).is_ok());
        assert!(super::download_waiting_for_space(
            &budget.try_reserve(7, Uuid::from_u128(2), 1, MARGIN + 200).err().unwrap()
        ).is_some());
        let mut other = budget.staging();
        assert!(super::stage_waiting_for_space(
            &other.reserve(7, 1, 0, &mut || Ok(MARGIN + 200)).unwrap_err()
        ));
        drop(stage);
        other.reserve(7, 90, 10, &mut || Ok(MARGIN + 200)).unwrap();
    }

    #[test]
    fn mid_file_free_space_does_not_stop_an_admitted_download_or_admit_more_promises() {
        let budget = Arc::new(DiskBudget::default());
        let existing = budget.try_reserve(1, Uuid::from_u128(1), 100, MARGIN + 300).unwrap();
        let mut install = budget.staging();
        install.reserve(1, 150, 50, &mut || Ok(MARGIN + 300)).unwrap();
        assert!(install.finish_file().is_err());
        assert!(install.begin_file(151).is_err());
        install.begin_file(100).unwrap();
        assert!(install.begin_file(1).is_err());
        // Raw available reflects all of the in-flight file and metadata,
        // before the installer can sync and debit it. Its future file still counts.
        assert!(existing.recheck(MARGIN + 150).is_ok());
        assert!(existing.recheck(MARGIN + 149).is_err());
        assert!(budget.try_reserve(1, Uuid::from_u128(2), 1, MARGIN + 150).is_err());
        install.finish_file().unwrap();
        assert!(existing.recheck(MARGIN + 150).is_ok());
        // The padded metadata envelope remains conservative until staging ends.
        drop(install);
        assert!(budget.try_reserve(1, Uuid::from_u128(2), 50, MARGIN + 150).is_ok());
    }

    #[test]
    fn stage_and_peer_writes_never_double_count_for_prior_downloads() {
        let budget = Arc::new(DiskBudget::default());
        let one = budget.try_reserve(1, Uuid::from_u128(1), 100, MARGIN + 300).unwrap();
        let two = budget.try_reserve(1, Uuid::from_u128(2), 100, MARGIN + 300).unwrap();
        let mut stage = budget.staging();
        stage.reserve(1, 80, 20, &mut || Ok(MARGIN + 300)).unwrap();
        stage.begin_file(60).unwrap();
        two.begin_write(50).unwrap();
        // Raw space reflects both in-flight writes and metadata. One's prior
        // grant still checks 100+50+20, but a third grant must not take credit.
        assert!(one.recheck(MARGIN + 170).is_ok());
        assert_eq!(one.recheck(MARGIN + 169).unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert!(super::download_waiting_for_space(
            &budget.try_reserve(1, Uuid::from_u128(3), 1, MARGIN + 170).err().unwrap()
        ).is_some());
        assert!(two.consume_written(49).is_err());
        two.consume_written(50).unwrap();
        stage.finish_file().unwrap();
        assert!(one.recheck(MARGIN + 170).is_ok());
        assert!(budget.try_reserve(1, Uuid::from_u128(3), 1, MARGIN + 170).is_err());
        drop(stage);
        assert!(budget.try_reserve(1, Uuid::from_u128(3), 20, MARGIN + 170).is_ok());
    }

    #[test]
    fn promised_download_capacity_wakes_only_when_matching_space_is_released() {
        let budget = Arc::new(DiskBudget::default());
        let mut stage = budget.staging();
        stage.reserve(1, 70, 10, &mut || Ok(MARGIN + 100)).unwrap();
        let own = Uuid::from_u128(1);
        let peer = budget.try_reserve(1, Uuid::from_u128(3), 10, MARGIN + 100).unwrap();
        let physical = budget.try_reserve(1, own, 30, MARGIN + 29).err().unwrap();
        assert_eq!(physical.kind(), io::ErrorKind::StorageFull);
        assert!(super::download_waiting_for_space(&physical).is_none());
        let pending = budget.try_reserve(1, own, 30, MARGIN + 100).err().unwrap();
        let wait = super::download_waiting_for_space(&pending).unwrap();
        assert!(!budget.capacity_changed(wait));
        let unrelated = budget.try_reserve(2, Uuid::from_u128(2), 1, MARGIN + 100).unwrap();
        drop(unrelated);
        assert!(!budget.capacity_changed(wait));
        stage.begin_file(5).unwrap();
        assert!(!budget.capacity_changed(wait));
        stage.finish_file().unwrap();
        assert!(!budget.capacity_changed(wait));
        peer.begin_write(4).unwrap();
        peer.consume_written(4).unwrap();
        assert!(!budget.capacity_changed(wait));
        // Credit a pre-existing cached byte, rather than booking a new write.
        peer.consume_written(1).unwrap();
        assert!(budget.capacity_changed(wait));
        let pending = budget.try_reserve(1, own, 30, MARGIN + 91).err().unwrap();
        let wait = super::download_waiting_for_space(&pending).unwrap();
        drop(stage);
        assert!(budget.capacity_changed(wait));
        assert!(budget.try_reserve(1, own, 30, MARGIN + 91).is_ok());
    }

    #[test]
    fn racing_install_and_download_cannot_both_admit_the_same_bytes() {
        let budget = Arc::new(DiskBudget::default());
        let start = Barrier::new(2);
        let checked = Barrier::new(2);
        thread::scope(|scope| {
            let a = scope.spawn(|| {
                let mut install = budget.staging();
                start.wait();
                let admitted = install.reserve(1, 60, 0, &mut || Ok(MARGIN + 100)).is_ok();
                checked.wait();
                admitted
            });
            let b = scope.spawn(|| {
                start.wait();
                let download = budget.try_reserve(1, Uuid::from_u128(1), 60, MARGIN + 100);
                checked.wait();
                download.is_ok()
            });
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
    }

    #[test]
    fn same_device_shares_margin_and_different_devices_do_not() {
        let budget = Arc::new(DiskBudget::default());
        let first = budget
            .try_reserve(1, Uuid::from_u128(1), 60, MARGIN + 100)
            .unwrap();
        let second = budget
            .try_reserve(1, Uuid::from_u128(2), 40, MARGIN + 100)
            .unwrap();
        assert_eq!(
            budget
                .try_reserve(1, Uuid::from_u128(3), 1, MARGIN + 100)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let other = budget
            .try_reserve(2, Uuid::from_u128(3), 100, MARGIN + 100)
            .unwrap();
        assert!(first.recheck(MARGIN + 99).is_err());
        drop(second);
        assert!(first.recheck(MARGIN + 60).is_ok());
        assert!(other.recheck(MARGIN + 99).is_err());
    }

    #[test]
    fn written_bytes_do_not_double_count_and_zero_retains_ownership() {
        let budget = Arc::new(DiskBudget::default());
        let id = Uuid::from_u128(1);
        let permit = budget.try_reserve(1, id, 100, MARGIN + 100).unwrap();
        assert_eq!(
            permit.consume_written(101).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(permit.recheck(MARGIN + 50).is_err());
        permit.consume_written(50).unwrap();
        assert!(permit.recheck(MARGIN + 50).is_ok());
        permit.consume_written(50).unwrap();
        assert_eq!(
            budget.try_reserve(2, id, 0, 0).err().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(permit);
        assert!(budget.try_reserve(2, id, 0, 0).is_ok());
    }

    #[test]
    fn overflow_and_probe_failure_leave_no_promise() {
        let budget = Arc::new(DiskBudget::default());
        let id = Uuid::from_u128(1);
        let permit = budget
            .try_reserve(1, Uuid::from_u128(2), 1, MARGIN + 1)
            .unwrap();
        assert_eq!(
            budget
                .try_reserve(1, id, u64::MAX, u64::MAX)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::StorageFull
        );
        assert!(
            budget
                .try_reserve_with(1, id, 0, || Err(io::ErrorKind::NotFound.into()))
                .is_err()
        );
        assert!(budget.try_reserve(1, id, 0, MARGIN + 1).is_ok());
        drop(permit);
    }

    #[test]
    fn concurrent_workers_cannot_overcommit_one_volume() {
        let budget = Arc::new(DiskBudget::default());
        let start = Barrier::new(2);
        let checked = Barrier::new(2);
        thread::scope(|scope| {
            let start_one = |id| {
                start.wait();
                let permit = budget.try_reserve(1, Uuid::from_u128(id), 60, MARGIN + 100);
                checked.wait(); // Do not release the winner before both attempts.
                permit.is_ok()
            };
            let a = scope.spawn(move || start_one(1));
            let b = scope.spawn(move || start_one(2));
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert!(
            budget
                .try_reserve(1, Uuid::from_u128(3), 100, MARGIN + 100)
                .is_ok()
        );
    }

    #[test]
    fn expand_remaining_checks_delta_and_updates_reservation() {
        let budget = Arc::new(DiskBudget::default());
        let id = Uuid::new_v4();
        let permit = budget.try_reserve(1, id, 40, MARGIN + 100).unwrap();
        assert!(permit.expand_remaining(60, || Ok(MARGIN + 100)).is_ok());
        assert_eq!(
            permit
                .expand_remaining(1, || Ok(MARGIN + 100))
                .unwrap_err()
                .kind(),
            io::ErrorKind::StorageFull
        );
        // Existing reservation stays intact after failed expansion.
        assert_eq!(
            budget
                .try_reserve(1, Uuid::new_v4(), 1, MARGIN + 100)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn concurrent_part_writes_on_one_permit_account_accurately_and_rollback_on_abort() {
        let budget = Arc::new(DiskBudget::default());
        let permit = budget.try_reserve(1, Uuid::from_u128(1), 100, MARGIN + 100).unwrap();
        let p0 = permit.begin_part_write(0, 40).unwrap();
        let p1 = permit.begin_part_write(1, 35).unwrap();
        assert!(permit.begin_part_write(0, 1).is_err());
        assert!(permit.begin_part_write(2, 26).is_err());
        // Part 2 rechecks while parts 0 and 1 have 75 bytes in flight on disk.
        assert!(permit.recheck_for_part_with(2, || Ok(MARGIN + 25)).is_ok());
        assert_eq!(
            permit.recheck_for_part_with(2, || Ok(MARGIN + 24)).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        // Dropping p1 without commit rolls back its 35-byte in-flight marker.
        drop(p1);
        assert!(permit.recheck_for_part_with(2, || Ok(MARGIN + 59)).is_err());
        assert!(permit.recheck_for_part_with(2, || Ok(MARGIN + 60)).is_ok());
        // Committing p0 debits 40 bytes from remaining (100 -> 60).
        p0.commit().unwrap();
        assert!(permit.recheck(MARGIN + 60).is_ok());
        assert!(permit.recheck(MARGIN + 59).is_err());
    }

    #[test]
    fn space_shortfall_and_preflight_diagnostics_report_exact_required_and_available_bytes() {
        let budget = Arc::new(DiskBudget::default());
        let err = budget.try_reserve(1, Uuid::from_u128(1), 500, MARGIN + 200).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull);
        let shortfall = super::space_shortfall(&err).unwrap();
        assert_eq!(shortfall.required, MARGIN + 500);
        assert_eq!(shortfall.available, MARGIN + 200);
        assert_eq!(shortfall.missing(), 300);

        let held = budget.try_reserve(1, Uuid::from_u128(2), 400, MARGIN + 500).unwrap();
        // Preflight detects physical shortfall before hashing.
        let pre_full = budget.preflight_check(1, 600, || Ok(MARGIN + 500)).unwrap_err();
        assert_eq!(pre_full.kind(), io::ErrorKind::StorageFull);
        assert_eq!(
            super::space_shortfall(&pre_full),
            Some(super::SpaceShortfall { required: MARGIN + 600, available: MARGIN + 500 })
        );
        // Preflight detects capacity wait with shortfall breakdown without reserving.
        let pre_wait = budget.preflight_check(1, 200, || Ok(MARGIN + 500)).unwrap_err();
        let wait = super::download_waiting_for_space(&pre_wait).unwrap();
        assert_eq!(
            wait.shortfall(),
            Some(super::SpaceShortfall { required: MARGIN + 600, available: MARGIN + 500 })
        );
        assert_eq!(super::space_shortfall(&pre_wait), wait.shortfall());
        // Stage shortfall also surfaces exact bytes.
        let mut stage = budget.staging();
        let stage_wait = stage.reserve(1, 150, 50, &mut || Ok(MARGIN + 500)).unwrap_err();
        assert!(super::stage_waiting_for_space(&stage_wait));
        assert_eq!(
            super::space_shortfall(&stage_wait),
            Some(super::SpaceShortfall { required: MARGIN + 600, available: MARGIN + 500 })
        );
        drop(held);
        assert!(budget.preflight_check(1, 200, || Ok(MARGIN + 500)).is_ok());
    }
}
