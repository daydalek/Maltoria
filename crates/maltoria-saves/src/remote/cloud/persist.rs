//! Four purpose-bound, per-device cloud grants. Plain files hold no credentials.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    GoogleSaves,
    GoogleArchives,
    OneDriveSaves,
    OneDriveArchives,
}
impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::GoogleSaves => "v1-google-drive.appdata",
            Self::GoogleArchives => "v1-google-drive.file",
            Self::OneDriveSaves => "v1-onedrive-files.readwrite.appfolder",
            Self::OneDriveArchives => "v1-onedrive-files.read",
        }
    }
    fn state(self) -> &'static State {
        static STATES: OnceLock<[State; 4]> = OnceLock::new();
        &STATES.get_or_init(|| std::array::from_fn(|_| State::default()))[self as usize]
    }
}
pub trait Vault: Send + Sync {
    fn read(&self, role: Role) -> io::Result<Option<Vec<u8>>>;
    fn write(&self, role: Role, value: &[u8]) -> io::Result<()>;
    fn remove(&self, role: Role) -> io::Result<()>;
    // Only fixed, nonsecret, device-local markers.
    fn blocked(&self, role: Role) -> io::Result<bool>;
    fn fence(&self, role: Role) -> io::Result<()>;
    fn unfence(&self, role: Role) -> io::Result<()>;
}
static VAULT: OnceLock<Box<dyn Vault>> = OnceLock::new();
pub fn install_vault(v: Box<dyn Vault>) {
    let _ = VAULT.set(v);
}
fn vault() -> io::Result<&'static dyn Vault> {
    VAULT.get().map(Box::as_ref).ok_or_else(unavailable)
}

#[derive(Debug, PartialEq, Eq)]
enum Issue {
    Store,
    Reauthorize,
    Pending,
}
impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Store => "local credential store unavailable",
            Self::Reauthorize => "cloud sign-in required",
            Self::Pending => "old local credential could not be erased",
        })
    }
}
impl std::error::Error for Issue {}
fn unavailable() -> io::Error {
    io::Error::other(Issue::Store)
}
fn pending() -> io::Error {
    io::Error::other(Issue::Pending)
}
pub fn reauthorize() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Issue::Reauthorize)
}
fn classified(e: &io::Error) -> Option<&Issue> {
    e.get_ref()?.downcast_ref()
}
pub fn cleanup_pending(e: &io::Error) -> bool {
    classified(e) == Some(&Issue::Pending)
}
pub fn store_unavailable(e: &io::Error) -> bool {
    matches!(classified(e), Some(Issue::Store | Issue::Pending))
}
pub fn needs_reauthorization(e: &io::Error) -> bool {
    classified(e) == Some(&Issue::Reauthorize)
}
fn stale() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cloud sign-in changed")
}
fn checked(v: &str, cap: usize) -> bool {
    !v.is_empty() && v.len() <= cap && v.bytes().all(|x| x.is_ascii_graphic())
}
pub fn client_fingerprint(id: &str) -> String {
    format!("{:x}", Sha256::digest(id.as_bytes()))
}

#[derive(Clone)]
pub struct ConnectionInfo {
    pub account: String,
    pub client: String,
    pub remembered: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    role: String,
    client: String,
    account: String,
    refresh: String,
}
impl Record {
    fn info(&self) -> ConnectionInfo {
        ConnectionInfo {
            account: self.account.clone(),
            client: self.client.clone(),
            remembered: true,
        }
    }
    fn read(role: Role) -> io::Result<Option<Self>> {
        let v = vault()?;
        if v.blocked(role).map_err(|_| unavailable())? {
            return Ok(None);
        }
        let Some(b) = v.read(role).map_err(|_| unavailable())? else {
            return Ok(None);
        };
        if b.len() > 32 * 1024 {
            return Err(unavailable());
        }
        let r: Self = serde_json::from_slice(&b).map_err(|_| unavailable())?;
        if r.role != role.name()
            || r.client.len() != 64
            || !r
                .client
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !checked(&r.account, 2048)
            || !checked(&r.refresh, 16384)
        {
            return Err(unavailable());
        }
        Ok(Some(r))
    }
}
#[derive(Default)]
struct State {
    epoch: AtomicU64,
    gate: Mutex<Live>,
}
#[derive(Default)]
struct Live {
    active: Option<Arc<Grant>>,
    pending: bool,
    suppress_restore: bool,
}
struct Grant {
    account: String,
    client: String,
    remembered: AtomicBool,
    refresh: Mutex<Option<String>>,
    access: Mutex<Option<(String, Instant)>>,
    candidate: Mutex<Option<(String, Candidate)>>,
}
impl Grant {
    fn new(account: String, client: String, refresh: Option<String>, remembered: bool) -> Self {
        Self {
            account,
            client,
            remembered: AtomicBool::new(remembered),
            refresh: Mutex::new(refresh),
            access: Mutex::new(None),
            candidate: Mutex::new(None),
        }
    }
    fn info(&self) -> ConnectionInfo {
        ConnectionInfo {
            account: self.account.clone(),
            client: self.client.clone(),
            remembered: self.remembered.load(Ordering::Acquire),
        }
    }
}
pub fn status(role: Role) -> io::Result<Option<ConnectionInfo>> {
    let state = role.state();
    let live = state.gate.lock().map_err(|_| unavailable())?;
    if live.pending
        || match VAULT.get() {
            Some(v) => v.blocked(role).map_err(|_| unavailable())?,
            None => false,
        }
    {
        return Err(pending());
    }
    if let Some(grant) = &live.active {
        return Ok(Some(grant.info()));
    }
    if live.suppress_restore {
        return Ok(None);
    }
    Ok(Record::read(role)?.map(|r| r.info()))
}
fn erase(role: Role) -> io::Result<()> {
    let v = vault()?;
    let protected = v.fence(role).is_ok();
    if v.remove(role).is_err() {
        return Err(if protected { pending() } else { unavailable() });
    }
    v.unfence(role).map_err(|_| pending())
}
/// Fence and erase a legacy on-disk grant without revoking a live
/// session-only lease or promoting it without fresh consent.
pub fn erase_saved_only(role: Role) -> io::Result<()> {
    let mut live = role.state().gate.lock().map_err(|_| unavailable())?;
    if let Some(g) = &live.active {
        g.remembered.store(false, Ordering::Release);
    }
    live.suppress_restore = true;
    let result = erase(role);
    live.pending = result.is_err() && VAULT.get().is_some();
    result
}

pub fn forget(role: Role) -> io::Result<()> {
    let state = role.state();
    state.epoch.fetch_add(1, Ordering::AcqRel);
    let mut live = state.gate.lock().map_err(|_| unavailable())?;
    state.epoch.fetch_add(1, Ordering::AcqRel);
    live.active = None;
    live.suppress_restore = true;
    let result = erase(role);
    live.pending = result.is_err() && VAULT.get().is_some();
    result
}

pub struct Ticket {
    role: Role,
    client: String,
    epoch: u64,
    remember: bool,
}
impl Ticket {
    pub fn new(role: Role, client_id: &str, remember: bool) -> io::Result<Self> {
        if !checked(client_id, 512) {
            return Err(stale());
        }
        Ok(Self {
            role,
            client: client_fingerprint(client_id),
            epoch: role.state().epoch.load(Ordering::Acquire),
            remember,
        })
    }
    pub fn check(&self) -> io::Result<()> {
        if self.epoch == self.role.state().epoch.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(stale())
        }
    }
    pub fn bind(self, account: &str, refresh: Option<&str>) -> io::Result<Lease> {
        if !checked(account, 2048) || refresh.is_some_and(|r| !checked(r, 16384)) {
            return Err(reauthorize());
        }
        let state = self.role.state();
        let mut live = state.gate.lock().map_err(|_| unavailable())?;
        let epoch = self.epoch.checked_add(1).ok_or_else(stale)?;
        state
            .epoch
            .compare_exchange(self.epoch, epoch, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| stale())?;
        let mut rt = refresh.map(str::to_owned);
        if rt.is_none() && self.remember && !live.suppress_restore {
            if let Ok(Some(old)) = Record::read(self.role)
                && old.client == self.client
                && old.account == account
            {
                rt = Some(old.refresh);
            }
        }
        let grant = Arc::new(Grant::new(account.to_owned(), self.client, rt, false));
        let lease = Lease {
            role: self.role,
            epoch,
            grant: grant.clone(),
        };
        let durable = self.remember && lease.save().is_ok();
        live.pending = false;
        live.active = None;
        live.suppress_restore = !durable;
        if !durable && VAULT.get().is_some() {
            let r = erase(self.role);
            live.pending = r.is_err();
            if let Err(e) = r
                && !cleanup_pending(&e)
            {
                return Err(e);
            }
        }
        grant.remembered.store(durable, Ordering::Release);
        lease.check()?;
        live.active = Some(grant);
        Ok(lease)
    }
    pub fn restore(self, expected: Option<&str>) -> io::Result<Option<(String, Lease)>> {
        let state = self.role.state();
        let mut live = state.gate.lock().map_err(|_| unavailable())?;
        self.check()?;
        let matches = |account: &str, client: &str| {
            self.client == client && expected.is_none_or(|a| a == account)
        };
        let grant = if let Some(g) = &live.active {
            if !matches(&g.account, &g.client)
                || (!self.remember && g.remembered.load(Ordering::Acquire))
            {
                return Ok(None);
            }
            if g.refresh.lock().map_err(|_| unavailable())?.is_none()
                && !g
                    .access
                    .lock()
                    .map_err(|_| unavailable())?
                    .as_ref()
                    .is_some_and(|(_, expires)| *expires > Instant::now())
            {
                return Ok(None);
            }
            g.clone()
        } else {
            if !self.remember || live.suppress_restore {
                return Ok(None);
            }
            let Some(r) = Record::read(self.role)? else {
                return Ok(None);
            };
            if !matches(&r.account, &r.client) {
                return Ok(None);
            }
            let g = Arc::new(Grant::new(r.account, r.client, Some(r.refresh), true));
            live.active = Some(g.clone());
            g
        };
        self.check()?;
        Ok(Some((
            grant.account.clone(),
            Lease {
                role: self.role,
                epoch: self.epoch,
                grant,
            },
        )))
    }
}

/// Rotated but not yet account-attested. Retained in RAM only.
pub struct Candidate {
    pub access: String,
    pub refresh: String,
    pub expires: Instant,
}
#[derive(Clone)]
pub struct Lease {
    role: Role,
    epoch: u64,
    grant: Arc<Grant>,
}
impl Lease {
    pub fn check(&self) -> io::Result<()> {
        if self.epoch == self.role.state().epoch.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(stale())
        }
    }
    pub fn remembered(&self) -> bool {
        self.check().is_ok() && self.grant.remembered.load(Ordering::Acquire)
    }
    /// Upgrade this exact, still-active grant only on explicit device-storage consent.
    pub(super) fn remember_on_device(&self) -> io::Result<()> {
        let mut live = self.role.state().gate.lock().map_err(|_| unavailable())?;
        self.check()?;
        if !live.active.as_ref().is_some_and(|g| Arc::ptr_eq(g, &self.grant)) {
            return Err(stale());
        }
        if self.remembered() { return Ok(()); }
        if self.grant.refresh.lock().map_err(|_| unavailable())?.is_none() {
            return Err(reauthorize());
        }
        self.save()?;
        live.suppress_restore = false;
        live.pending = false;
        self.grant.remembered.store(true, Ordering::Release);
        Ok(())
    }
    pub fn cache_access(&self, access: &str, expires: Instant) -> io::Result<()> {
        self.check()?;
        if !checked(access, 16384) {
            return Err(reauthorize());
        }
        *self.grant.access.lock().map_err(|_| unavailable())? = Some((access.to_owned(), expires));
        self.check()
    }
    pub fn cached_access(&self) -> io::Result<Option<(String, Instant)>> {
        self.check()?;
        let mut g = self.grant.access.lock().map_err(|_| unavailable())?;
        if g.as_ref().is_some_and(|(_, e)| *e <= Instant::now()) {
            *g = None
        }
        self.check()?;
        Ok(g.clone())
    }
    /// For use inside the serialized refresh callback; the basis must be the
    /// exact predecessor from that invocation.
    pub fn take_candidate(&self, basis: &str) -> io::Result<Option<Candidate>> {
        self.check()?;
        Ok(self
            .grant
            .candidate
            .lock()
            .map_err(|_| unavailable())?
            .take()
            .filter(|(b, _)| b == basis)
            .map(|(_, v)| v))
    }
    pub fn park_candidate(&self, basis: &str, candidate: Candidate) -> io::Result<()> {
        self.check()?;
        if !checked(basis, 16384)
            || !checked(&candidate.access, 16384)
            || !checked(&candidate.refresh, 16384)
        {
            return Err(reauthorize());
        }
        *self.grant.candidate.lock().map_err(|_| unavailable())? =
            Some((basis.to_owned(), candidate));
        self.check()
    }
    fn save(&self) -> io::Result<()> {
        #[derive(Serialize)]
        struct Row<'a> {
            role: &'a str,
            client: &'a str,
            account: &'a str,
            refresh: &'a str,
        }
        let g = &self.grant;
        let r = g.refresh.lock().map_err(|_| unavailable())?;
        let data = serde_json::to_vec(&Row {
            role: self.role.name(),
            client: &g.client,
            account: &g.account,
            refresh: r.as_deref().ok_or_else(unavailable)?,
        })
        .map_err(|_| unavailable())?;
        let v = vault()?;
        v.fence(self.role).map_err(|_| unavailable())?;
        v.write(self.role, &data).map_err(|_| unavailable())?;
        v.unfence(self.role).map_err(|_| unavailable())
    }
    pub fn refresh<T>(
        &self,
        local: Option<&str>,
        run: impl FnOnce(&str) -> io::Result<(T, Option<String>)>,
    ) -> io::Result<T> {
        let state = self.role.state();
        let mut live = state.gate.lock().map_err(|_| unavailable())?;
        self.check()?;
        let mut r = self.grant.refresh.lock().map_err(|_| unavailable())?;
        let Some(prior) = r.as_deref().or(local) else {
            *self.grant.access.lock().map_err(|_| unavailable())? = None;
            live.active = None;
            live.suppress_restore = true;
            state.epoch.fetch_add(1, Ordering::AcqRel);
            return Err(reauthorize());
        };
        let (out, next) = match run(prior) {
            Ok(x) => x,
            Err(e) if needs_reauthorization(&e) && self.check().is_ok() => {
                drop(r);
                state.epoch.fetch_add(1, Ordering::AcqRel);
                live.active = None;
                live.suppress_restore = true;
                live.pending = VAULT.get().is_some() && erase(self.role).is_err();
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.check()?;
        if let Some(next) = next {
            if !checked(&next, 16384) {
                return Err(reauthorize());
            }
            *r = Some(next);
            drop(r);
            if self.grant.remembered.load(Ordering::Acquire) && self.save().is_err() {
                self.grant.remembered.store(false, Ordering::Release);
                live.suppress_restore = true;
                live.pending = VAULT.get().is_some() && erase(self.role).is_err();
            }
        }
        self.check()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    #[derive(Default)]
    struct Fake {
        storage: Mutex<BTreeMap<&'static str, Vec<u8>>>,
        blocked: Mutex<BTreeSet<&'static str>>,
        locked: AtomicBool,
    }
    impl Vault for Arc<Fake> {
        fn read(&self, r: Role) -> io::Result<Option<Vec<u8>>> {
            if self.locked.load(Ordering::Acquire) {
                return Err(unavailable());
            }
            Ok(self.storage.lock().unwrap().get(r.name()).cloned())
        }
        fn write(&self, r: Role, b: &[u8]) -> io::Result<()> {
            if self.locked.load(Ordering::Acquire) {
                return Err(unavailable());
            }
            self.storage.lock().unwrap().insert(r.name(), b.to_vec());
            Ok(())
        }
        fn remove(&self, r: Role) -> io::Result<()> {
            if self.locked.load(Ordering::Acquire) {
                return Err(unavailable());
            }
            self.storage.lock().unwrap().remove(r.name());
            Ok(())
        }
        fn blocked(&self, r: Role) -> io::Result<bool> {
            Ok(self.blocked.lock().unwrap().contains(r.name()))
        }
        fn fence(&self, r: Role) -> io::Result<()> {
            self.blocked.lock().unwrap().insert(r.name());
            Ok(())
        }
        fn unfence(&self, r: Role) -> io::Result<()> {
            self.blocked.lock().unwrap().remove(r.name());
            Ok(())
        }
    }
    #[test]
    fn scoped_restart_rotation_logout_and_locked_store() {
        let fake = Arc::new(Fake::default());
        install_vault(Box::new(fake.clone()));
        let role = Role::OneDriveSaves;
        let ticket = |role, client| Ticket::new(role, client, true).unwrap();
        let reopen = || *role.state().gate.lock().unwrap() = Live::default();
        // A temporary login remains RAM-only across a failed upgrade. A successful
        // explicit upgrade survives an actual empty in-memory session on restart.
        let temporary = Ticket::new(role, "client", false).unwrap().bind("account", Some("upgrade-fixture")).unwrap();
        assert!(!temporary.remembered());
        fake.locked.store(true, Ordering::Release);
        assert!(temporary.remember_on_device().is_err());
        assert!(!temporary.remembered());
        fake.locked.store(false, Ordering::Release);
        temporary.remember_on_device().unwrap();
        assert!(temporary.remembered());
        reopen();
        assert!(ticket(role, "client").restore(Some("account")).unwrap().unwrap().1.remembered());
        forget(role).unwrap();
        let no_refresh = Ticket::new(role, "client", false).unwrap().bind("account", None).unwrap();
        assert!(needs_reauthorization(&no_refresh.remember_on_device().unwrap_err()));
        let first = ticket(role, "client")
            .bind("account", Some("old-fixture"))
            .unwrap();
        assert!(first.remembered());
        assert!(
            Ticket::new(role, "client", false)
                .unwrap()
                .restore(Some("account"))
                .unwrap()
                .is_none()
        );
        reopen();
        // Crash after Remember was turned off, but before the old vault entry was removed.
        fake.locked.store(true, Ordering::Release);
        assert!(
            Ticket::new(role, "client", false)
                .unwrap()
                .restore(None)
                .unwrap()
                .is_none()
        );
        fake.locked.store(false, Ordering::Release);
        assert!(fake.storage.lock().unwrap().contains_key(role.name()));
        assert!(
            ticket(Role::OneDriveArchives, "client")
                .restore(None)
                .unwrap()
                .is_none()
        );
        assert!(ticket(role, "different").restore(None).unwrap().is_none());
        assert!(
            ticket(role, "client")
                .restore(Some("another"))
                .unwrap()
                .is_none()
        );
        let (account, adapter) = ticket(role, "client")
            .restore(Some("account"))
            .unwrap()
            .unwrap();
        assert_eq!(account, "account");
        let err = adapter
            .refresh::<()>(None, |basis| {
                adapter.park_candidate(
                    basis,
                    Candidate {
                        access: "unattested-fixture".into(),
                        refresh: "rotated-fixture".into(),
                        expires: Instant::now() + std::time::Duration::from_secs(30),
                    },
                )?;
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "synthetic identity probe interruption",
                ))
            })
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        drop(adapter);
        assert_eq!(Record::read(role).unwrap().unwrap().refresh, "old-fixture");
        let (_, adapter) = ticket(role, "client")
            .restore(Some("account"))
            .unwrap()
            .unwrap();
        assert!(adapter.cached_access().unwrap().is_none());
        adapter
            .refresh(None, |basis| {
                assert_eq!(basis, "old-fixture");
                let token = adapter.take_candidate(basis)?.unwrap();
                assert_eq!(token.access, "unattested-fixture");
                Ok(((), Some(token.refresh)))
            })
            .unwrap();
        assert_eq!(
            Record::read(role).unwrap().unwrap().refresh,
            "rotated-fixture"
        );

        let old_callback = ticket(role, "client");
        std::thread::scope(|scope| {
            let (s, r) = std::sync::mpsc::channel();
            let (resume, wait) = std::sync::mpsc::channel();
            let worker = scope.spawn(move || {
                adapter.refresh(None, |_| {
                    s.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(((), Some("late-fixture".into())))
                })
            });
            r.recv().unwrap();
            let disconnect = scope.spawn(|| forget(role).unwrap());
            while first.check().is_ok() {
                std::thread::yield_now();
            }
            resume.send(()).unwrap();
            assert!(worker.join().unwrap().is_err());
            disconnect.join().unwrap();
        });
        assert!(old_callback.bind("account", Some("late-fixture")).is_err());
        assert!(fake.storage.lock().unwrap().is_empty());

        ticket(role, "client")
            .bind("old", Some("durable-fixture"))
            .unwrap();
        fake.locked.store(true, Ordering::Release);
        let second = Ticket::new(role, "client", false)
            .unwrap()
            .bind("new", None)
            .unwrap();
        assert!(!second.remembered());
        second
            .cache_access(
                "memory-only-fixture",
                Instant::now() + std::time::Duration::from_secs(30),
            )
            .unwrap();
        assert!(
            ticket(role, "client")
                .restore(Some("new"))
                .unwrap()
                .is_some()
        );
        assert!(
            Ticket::new(role, "client", false)
                .unwrap()
                .restore(Some("new"))
                .unwrap()
                .is_some()
        );
        assert!(cleanup_pending(&status(role).err().unwrap()));
        reopen();
        fake.locked.store(false, Ordering::Release);
        assert!(!fake.storage.lock().unwrap().is_empty());
        assert!(ticket(role, "client").restore(None).unwrap().is_none());
        assert!(cleanup_pending(&status(role).err().unwrap()));
        forget(role).unwrap();
        assert!(status(role).unwrap().is_none());

        ticket(role, "client")
            .bind("old", Some("to-remove-fixture"))
            .unwrap();
        fake.locked.store(true, Ordering::Release);
        assert!(cleanup_pending(&forget(role).unwrap_err()));
        reopen();
        fake.locked.store(false, Ordering::Release);
        assert!(ticket(role, "client").restore(None).unwrap().is_none());
        assert!(cleanup_pending(&status(role).err().unwrap()));
        forget(role).unwrap();
        assert!(status(role).unwrap().is_none());

        let once = Ticket::new(role, "client", false).unwrap().bind("session", None).unwrap();
        once.cache_access("temporary", Instant::now() + std::time::Duration::from_secs(30)).unwrap();
        erase_saved_only(role).unwrap();
        assert!(once.check().is_ok());
        assert!(once.cached_access().unwrap().is_some());
        assert!(!once.remembered());
        let expired = once.refresh::<()>(None, |_| unreachable!()).unwrap_err();
        assert!(needs_reauthorization(&expired));
        assert!(status(role).unwrap().is_none());
        assert!(once.check().is_err());
    }
}
