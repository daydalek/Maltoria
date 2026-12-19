//! In-process promises for bytes not yet written, keyed by filesystem device.
//! This is admission control, not an OS allocation: external writes can still
//! reduce free space between a recheck and a write.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const MARGIN: u64 = 16 << 20;

#[derive(Default)]
pub(crate) struct DiskBudget {
    ledger: Mutex<Ledger>,
}

#[derive(Default)]
struct Ledger {
    promises: BTreeMap<Uuid, (u64, u64)>,
    preparing_install: BTreeSet<u64>,
}

#[derive(Debug)]
struct InstallBusy(u64);
impl std::fmt::Display for InstallBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an installation is staging on this volume")
    }
}
impl std::error::Error for InstallBusy {}

pub(crate) fn install_blocked_device(err: &io::Error) -> Option<u64> {
    err.get_ref()?
        .downcast_ref::<InstallBusy>()
        .map(|busy| busy.0)
}

fn full() -> io::Error {
    io::Error::new(
        io::ErrorKind::StorageFull,
        "insufficient archive download space",
    )
}

fn check(
    promises: &BTreeMap<Uuid, (u64, u64)>,
    device: u64,
    additional: u64,
    available: u64,
) -> io::Result<()> {
    let committed = promises
        .values()
        .filter(|(dev, _)| *dev == device)
        .try_fold(additional, |sum, (_, bytes)| {
            sum.checked_add(*bytes).ok_or_else(full)
        })?;
    if committed != 0 && committed.checked_add(MARGIN).ok_or_else(full)? > available {
        return Err(full());
    }
    Ok(())
}

impl DiskBudget {
    pub(crate) fn preparing_install(&self, device: u64) -> bool {
        self.ledger
            .lock()
            .is_ok_and(|state| state.preparing_install.contains(&device))
    }

    /// Expanded archive size is checked by the installer before writing. Until
    /// that staging write finishes, do not admit competing same-volume bytes;
    /// different volumes and ordinary review/registration remain independent.
    pub(crate) fn try_prepare_install(self: &Arc<Self>, device: u64) -> io::Result<InstallPermit> {
        let mut state = self
            .ledger
            .lock()
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        if state.promises.values().any(|(active, _)| *active == device)
            || !state.preparing_install.insert(device)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the volume is busy with another transfer",
            ));
        }
        Ok(InstallPermit {
            budget: self.clone(),
            device,
        })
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
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        if state.preparing_install.contains(&device) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                InstallBusy(device),
            ));
        }
        let promises = &mut state.promises;
        if promises.contains_key(&task) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "archive space already reserved",
            ));
        }
        check(promises, device, remaining, available()?)?;
        promises.insert(task, (device, remaining));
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

pub(crate) struct InstallPermit {
    budget: Arc<DiskBudget>,
    device: u64,
}

impl Drop for InstallPermit {
    fn drop(&mut self) {
        self.budget
            .ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .preparing_install
            .remove(&self.device);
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
        let ledger = self
            .budget
            .ledger
            .lock()
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        check(&ledger.promises, self.device, 0, available()?)
    }

    /// Debit only after the write is durable. Until then the reservation may
    /// temporarily double-count occupied bytes; it never grants extra credit.
    pub(crate) fn consume_written(&self, delta: u64) -> io::Result<()> {
        let mut ledger = self
            .budget
            .ledger
            .lock()
            .map_err(|_| io::Error::other("archive space budget unavailable"))?;
        let (_, bytes) = ledger
            .promises
            .get_mut(&self.task)
            .ok_or(io::ErrorKind::NotFound)?;
        *bytes = bytes
            .checked_sub(delta)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.budget
            .ledger
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .promises
            .remove(&self.task);
    }
}

#[cfg(test)]
mod tests {
    use super::{DiskBudget, MARGIN};
    use std::{
        io,
        sync::{Arc, Barrier},
        thread,
    };
    use uuid::Uuid;

    #[test]
    fn staging_install_and_archive_download_share_same_volume_only() {
        let budget = Arc::new(DiskBudget::default());
        let install = budget.try_prepare_install(7).unwrap();
        let problem = budget
            .try_reserve(7, Uuid::from_u128(1), 100, MARGIN + 100)
            .err()
            .unwrap();
        assert_eq!(super::install_blocked_device(&problem), Some(7));
        assert!(
            budget
                .try_reserve(8, Uuid::from_u128(2), 100, MARGIN + 100)
                .is_ok()
        );
        drop(install);
        let download = budget
            .try_reserve(7, Uuid::from_u128(1), 100, MARGIN + 100)
            .unwrap();
        assert!(budget.try_prepare_install(7).is_err());
        drop(download);
        assert!(budget.try_prepare_install(7).is_ok());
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
            io::ErrorKind::StorageFull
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
}
