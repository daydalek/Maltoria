//! A delivery plan pins hashes, not a second copy of the save bytes.
use super::*;
use crate::{GameIdentity, Progress, Source, batch::Target};

pub(crate) fn matches_game(a: &GameIdentity, b: &GameIdentity) -> bool {
    crate::identity::work_match::classify(a,b).automatic()
}

fn receipt(repo: &Repository, game: &GameIdentity) -> io::Result<PathBuf> {
    if !id_ok(&game.set_id) {
        return Err(bad("invalid set"));
    }
    Ok(repo.root().join(format!("last-save-{}.json", game.set_id)))
}

// This binding never goes to the remote. A local comparison baseline alone
// cannot prove that an unchanged game has reached a newly selected account.
#[derive(Deserialize)]
#[serde(untagged)]
enum Receipt {
    Bound { target: String, snapshot: Snapshot },
    Legacy(Snapshot),
}

impl Repository {
    fn delivery(&self, game: &GameIdentity) -> io::Result<Option<(Snapshot, Option<String>)>> {
        let saved: Receipt = match crate::repository::load(&receipt(self, game)?) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let (snap, target) = match saved {
            Receipt::Bound { target, snapshot } => (snapshot, Some(target)),
            Receipt::Legacy(snapshot) => (snapshot, None),
        };
        snap.validate()?;
        Ok((snap.game.set_id == game.set_id
            && snap.game.install_id == game.install_id
            && matches_game(game, &snap.game)
            && crate::ordering_ms(snap.created_ms, crate::now_ms()).is_some())
        .then_some((snap, target)))
    }

    /// Upload immutable repository objects, never re-read a running game's files.
    pub fn deliver_snapshot(&self, remote: &Remote, target: &str, id: &str) -> io::Result<TransferStats> {
        let snap = self.read_snapshot(id)?;
        if self.delivery(&snap.game)?.is_some_and(|(s, t)| s.id == id && t.as_deref() == Some(target)) {
            return Ok(TransferStats::default());
        }
        let (_, stats) = remote.publish_selected(self, &device_id(self)?, &[id.to_owned()], None, None,
            &AtomicBool::new(false), &mut |_| {})?;
        self.record_delivery(&snap, target)?;
        Ok(stats)
    }

    pub fn last_delivery(&self, game: &GameIdentity) -> io::Result<Option<Snapshot>> {
        Ok(self.delivery(game)?.map(|(s, _)| s))
    }

    pub fn record_delivery(&self, snap: &Snapshot, target: &str) -> io::Result<()> {
        #[derive(Serialize)]
        struct Bound<'a> {
            target: &'a str,
            snapshot: &'a Snapshot,
        }
        snap.validate()?;
        let _guard = self.lock()?;
        if self
            .last_delivery(&snap.game)?
            .is_some_and(|old| old.created_ms > snap.created_ms)
        {
            return Ok(());
        }
        let mut file = tempfile::NamedTempFile::new_in(self.root())?;
        serde_json::to_writer(
            &mut file,
            &Bound {
                target,
                snapshot: snap,
            },
        )?;
        file.as_file().sync_all()?;
        file.persist(receipt(self, &snap.game)?)
            .map_err(|e| e.error)?;
        File::open(self.root())?.sync_all()
    }

    pub fn live_entries(
        &self,
        sources: &[Source],
        mut limit: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Vec<crate::Entry>> {
        let (entries, _) =
            crate::scan::scan(sources, self.root(), &mut limit, &mut |_, _, _, _| Ok(()))?;
        Ok(entries)
    }
}

pub struct StagedBackup {
    pub(super) games: BTreeMap<String, (Snapshot, Vec<Source>)>,
    pub total: usize,
    previous_targets: BTreeSet<Option<String>>,
}

impl StagedBackup {
    pub fn prepare(
        repo: &Repository,
        targets: &[Target],
        cancel: &AtomicBool,
        mut readiness: impl FnMut(&GameIdentity) -> Result<(), batch::Reason>,
        mut observe: impl FnMut(usize, usize, &Progress),
    ) -> io::Result<Self> {
        let _guard = repo.lock()?;
        if targets.is_empty() || targets.len() > MAX_GAMES {
            return Err(bad("invalid selection"));
        }
        let local = repo.list_snapshots()?;
        let mut games = BTreeMap::new();
        let mut previous_targets = BTreeSet::new();
        for (i, target) in targets.iter().enumerate() {
            check_cancelled(cancel)?;
            let game = &target.game;
            let Ok(sources) = &target.sources else {
                continue;
            };
            if readiness(game).is_err() {
                continue;
            }
            crate::restore::check_capture(repo.root(), game, sources)?;
            let (previous, previous_target) = match repo.delivery(game)? {
                Some((s, target)) => (Some(s), target),
                None => (None, None),
            };
            let latest = local.iter().rev().find(|s| {
                s.game.set_id == game.set_id
                    && s.trigger != crate::Trigger::Safety
                    && matches_game(game, &s.game)
                    && crate::ordering_ms(s.created_ms, crate::now_ms()).is_some()
            });
            let old = previous
                .as_ref()
                .into_iter()
                .chain(latest)
                .max_by_key(|s| s.created_ms);
            let entries = repo.live_entries(sources, |p| {
                check_cancelled(cancel)?;
                if p.files >= 10_000 || p.bytes > 1 << 30 {
                    return Err(bad("save exceeds backup limit"));
                }
                readiness(game).map_err(|_| bad("runtime changed"))?;
                observe(i, targets.len(), &p);
                Ok(())
            })?;
            if let Err(e) = crate::repository::enforce_empty_confirmation(
                repo.root(),
                game,
                sources,
                &entries,
                old,
                None,
            ) {
                if e.get_ref()
                    .is_some_and(|e| e.is::<crate::EmptyConfirmation>())
                {
                    continue;
                }
                return Err(e);
            }
            let locations = sources
                .iter()
                .map(|s| s.location.clone())
                .collect::<Vec<_>>();
            let snap = if let Some(old) = previous
                .as_ref()
                .filter(|s| s.entries == entries && s.locations == locations)
            {
                previous_targets.insert(previous_target);
                old.clone()
            } else {
                previous_targets.insert(None);
                Snapshot {
                    version: crate::FORMAT_VERSION,
                    id: Uuid::new_v4().to_string(),
                    game: game.clone(),
                    trigger: crate::Trigger::Manual,
                    created_ms: crate::next_capture_ms(crate::now_ms(), old.map(|s| s.created_ms)),
                    entries,
                    locations,
                }
            };
            snap.validate()?;
            games.insert(snap.id.clone(), (snap, sources.clone()));
        }
        check_cancelled(cancel)?;
        if games.is_empty() {
            return Err(bad("no available saves"));
        }
        Ok(Self {
            games,
            total: targets.len(),
            previous_targets,
        })
    }

    pub fn ids(&self) -> Vec<String> {
        self.games.keys().cloned().collect()
    }

    pub fn contains_set(&self, set: &str) -> bool {
        self.games.values().any(|(s, _)| s.game.set_id == set)
    }

    pub fn current_at(&self, target: &str) -> bool {
        self.previous_targets.len() == 1
            && self.previous_targets.first().and_then(Option::as_deref) == Some(target)
    }

    pub fn deliver(
        &self,
        repo: &Repository,
        remote: &Remote,
        target: &str,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(PublishProgress),
    ) -> io::Result<(Version, TransferStats)> {
        let result = remote.publish_selected(
            repo,
            &device_id(repo)?,
            &self.ids(),
            None,
            Some(self),
            cancel,
            progress,
        )?;
        for (snap, _) in self.games.values() {
            repo.record_delivery(snap, target)?;
        }
        Ok(result)
    }
}
