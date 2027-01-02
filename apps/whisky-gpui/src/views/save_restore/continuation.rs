//! One reversible restore proposal for manual and pre-launch continuation.
use super::*;
#[derive(Clone)]
pub(in crate::views) struct ConflictDetails {
    proposal: maltoria_saves::identity::presets::Prepared,
    request: Request,
    preview: Preview,
    snapshot: Snapshot,
    target_id: Option<String>,
    pub(in crate::views) add_count: usize,
    pub(in crate::views) replace_count: usize,
    pub(in crate::views) cloud_created_ms: i64,
    pub(in crate::views) cloud_file_count: usize,
    pub(in crate::views) cloud_bytes: u64,
    pub(in crate::views) local_file_count: usize,
    pub(in crate::views) local_bytes: u64,
    pub(in crate::views) local_modified_ms: Option<i64>,
}
impl ConflictDetails {
    pub(in crate::views) fn backend_change(&self) -> Option<(&str, &str)> {
        let old = &self.snapshot.game.backend;
        let new = &self.proposal.game.backend;
        maltoria_saves::identity::work_match::backend_review(old, new).then_some((old, new))
    }
    pub(in crate::views) fn physical_targets(&self) -> Vec<PathBuf> {
        self.request.locations.iter().map(|l| l.target.clone()).collect()
    }
    pub(in crate::views) fn context(&self) -> &maltoria_saves::identity::CatalogEntry {
        self.proposal.context()
    }
    pub(in crate::views) fn candidate_label(&self) -> Option<String> {
        self.proposal.candidate.then(|| {
            let display = |g: &maltoria_saves::GameIdentity| {
                let ids = g
                    .bindings
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{} · {}",
                    g.original_title.as_deref().unwrap_or(&g.title),
                    if ids.is_empty() {
                        g.source.as_str()
                    } else {
                        ids.as_str()
                    }
                )
            };
            format!(
                "{} → {}",
                display(&self.snapshot.game),
                display(&self.proposal.game)
            )
        })
    }
    pub(in crate::views) fn changed_bindings(&self) -> bool {
        self.proposal.review_binding
    }
    pub(in crate::views) fn summary_paths(&self) -> String {
        self.proposal
            .locations
            .iter()
            .map(|m| m.physical.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(in crate::views) fn target_paths(&self) -> Vec<String> {
        self.proposal
            .locations
            .iter()
            .map(|m| m.physical.display().to_string())
            .collect()
    }
    pub(in crate::views) fn keep_local_target(&self) -> maltoria_saves::batch::Target {
        maltoria_saves::batch::Target {
            game: self.proposal.game.clone(),
            sources: Ok(self.sources()),
        }
    }
    pub(in crate::views) fn publish_binding(&self, repo: &maltoria_saves::Repository) -> io::Result<()> {
        self.proposal.publish(repo.root())
    }
    fn sources(&self) -> Vec<maltoria_saves::Source> {
        self.proposal
            .locations
            .iter()
            .map(|m| maltoria_saves::Source {
                location: m.local.clone(),
                physical: m.physical.clone(),
            })
            .collect()
    }
    pub(in crate::views) fn apply(
        &self,
        repo: &maltoria_saves::Repository,
        probe: impl FnMut(&std::path::Path, &[PathBuf]) -> io::Result<()>,
    ) -> io::Result<()> {
        self.apply_with_safety_id(repo, probe).map(|_| ())
    }
    pub(in crate::views) fn apply_with_safety_id(
        &self,
        repo: &maltoria_saves::Repository,
        mut probe: impl FnMut(&std::path::Path, &[PathBuf]) -> io::Result<()>,
    ) -> io::Result<Option<String>> {
        let paths = self.physical_targets();
        for c in &self.request.containers {
            probe(c, &paths)?;
        }
        let fresh = restore::preview_for_binding(&self.request, &self.proposal)?;
        if fresh != self.preview {
            return Err(invalid(
                "save paths or files changed after preview; review again",
            ));
        }
        self.proposal.publish(repo.root())?;
        let ids: BTreeSet<_> = self.request.locations.iter().map(|l| l.id).collect();
        let approval = Approval {
            confirmed: ids.clone(),
            sensitive: ids,
            ..Default::default()
        };
        let safety_id = if self.add_count + self.replace_count > 0 {
            Some(restore::apply(&self.request, &self.preview, &approval, |c| probe(c, &paths))?.to_string())
        } else {
            None
        };
        let Some(target_id) = &self.target_id else {
            return Ok(safety_id);
        };
        let sources = self.sources();
        repo.record_delivery(
            &Snapshot {
                game: self.proposal.game.clone(),
                id: Uuid::new_v4().to_string(),
                entries: repo.live_entries(&sources, crate::saves::capture_limit)?,
                locations: sources.into_iter().map(|s| s.location).collect(),
                ..self.snapshot.clone()
            },
            target_id,
        )?;
        Ok(safety_id)
    }
}

/// One plan powers both automatic restore and the review/confirm path.
pub(in crate::views) fn resume_mapped(
    repo: &maltoria_saves::Repository,
    ctx: &maltoria_saves::identity::CatalogEntry,
    snapshot: &Snapshot,
    target_id: &str,
    known: &[PathBuf],
    mut probe: impl FnMut(&std::path::Path, &[PathBuf]) -> io::Result<()>,
) -> io::Result<Option<ConflictDetails>> {
    use maltoria_saves::identity::mapping;
    let details = prepare_review(repo, ctx, snapshot, Some(target_id), known, &mut probe)?;
    // Purely additive cloud updates (no replaced/removed files, no executables,
    // unambiguous identity & binding) are non-destructive and safe to auto-restore
    // seamlessly without blocking launch with a conflict modal.
    if details
        .preview
        .is_safe_additive_continuation(snapshot, &details.proposal)
    {
        details.apply(repo, probe)?;
        return Ok(None);
    }
    let (add_count, replace_count) = (details.add_count, details.replace_count);
    let game = &details.proposal.game;
    let known_live = if details.preview.has_existing_files() && add_count + replace_count > 0 {
        let sources = details.sources();
        if sources.iter().all(|s| s.physical.exists()) {
            let live = repo.live_entries(&sources, crate::saves::capture_limit)?;
            repo.last_delivery(game)?.is_some_and(|s| s.entries == live)
                || repo
                    .list_snapshots()?
                    .iter()
                    .rev()
                    .find(|s| {
                        s.game == *game
                            && s.trigger != maltoria_saves::Trigger::Safety
                            && s.id != snapshot.id
                    })
                    .is_some_and(|s| s.entries == live)
        } else {
            false
        }
    } else {
        true
    };
    if details.proposal.candidate
        || details.proposal.review_binding
        || !known_live
        || mapping::executable_payload(snapshot)
    {
        return Ok(Some(details));
    }
    details.apply(repo, probe)?;
    Ok(None)
}
pub(super) fn prepare_review(
    repo: &maltoria_saves::Repository,
    ctx: &maltoria_saves::identity::CatalogEntry,
    snapshot: &Snapshot,
    target_id: Option<&str>,
    known: &[PathBuf],
    mut probe: impl FnMut(&std::path::Path, &[PathBuf]) -> io::Result<()>,
) -> io::Result<ConflictDetails> {
    prepare_with_paths(
        repo,
        ctx,
        snapshot,
        target_id,
        known,
        probe,
        &BTreeMap::new(),
    )
}
pub(super) fn prepare_with_paths(
    repo: &maltoria_saves::Repository,
    ctx: &maltoria_saves::identity::CatalogEntry,
    snapshot: &Snapshot,
    target_id: Option<&str>,
    known: &[PathBuf],
    mut probe: impl FnMut(&std::path::Path, &[PathBuf]) -> io::Result<()>,
    custom: &BTreeMap<String, PathBuf>,
) -> io::Result<ConflictDetails> {
    use maltoria_saves::identity::presets;
    let proposal =
        presets::for_review_with_paths(repo.root(), ctx, &snapshot.clone().into(), custom)?;
    let paths: Vec<_> = proposal
        .locations
        .iter()
        .map(|m| m.physical.clone())
        .collect();
    let owner = Uuid::parse_str(&proposal.game.install_id).map_err(io::Error::other)?;
    let mut containers =
        restore::required_containers(&proposal.projected(repo.root())?, owner, known, &paths)?;
    containers.extend(proposal.prior_containers());
    containers.insert(PathBuf::from(&ctx.key.container).canonicalize()?);
    let request = Request {
        game: owner,
        repository: repo.root().into(),
        containers: containers.into_iter().collect(),
        allowed_roots: proposal
            .locations
            .iter()
            .map(|m| m.allowed.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        exact: false,
        locations: proposal
            .locations
            .iter()
            .map(|m| {
                Ok(Location {
                    id: Uuid::parse_str(&m.local.id).map_err(io::Error::other)?,
                    source_id: Some(Uuid::parse_str(&m.source.id).map_err(io::Error::other)?),
                    source: repo
                        .root()
                        .join("snapshots")
                        .join(format!("{}.json", snapshot.id)),
                    target: m.physical.clone(),
                    owned_files: Default::default(),
                    sensitive: true,
                })
            })
            .collect::<io::Result<_>>()?,
    };
    for c in &request.containers {
        probe(c, &paths)?;
    }
    let preview = restore::preview_for_binding(&request, &proposal)?;
    let counts = preview.counts();
    let cloud_file_count = snapshot
        .entries
        .iter()
        .filter(|e| e.object.is_some())
        .count();
    let cloud_bytes: u64 = snapshot
        .entries
        .iter()
        .filter(|e| e.object.is_some())
        .map(|e| e.size)
        .sum();
    let (local_file_count, local_bytes, local_modified_ms) =
        summarize_local_targets(&proposal.locations);
    let details = ConflictDetails {
        proposal,
        request,
        preview,
        snapshot: snapshot.clone(),
        target_id: target_id.map(str::to_owned),
        add_count: counts.add,
        replace_count: counts.replace,
        cloud_created_ms: snapshot.created_ms,
        cloud_file_count,
        cloud_bytes,
        local_file_count,
        local_bytes,
        local_modified_ms,
    };
    Ok(details)
}

fn summarize_local_targets(
    locations: &[maltoria_saves::identity::mapping::Mapped],
) -> (usize, u64, Option<i64>) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut newest_ms: Option<i64> = None;
    let mut stack: Vec<(PathBuf, usize)> = locations
        .iter()
        .map(|m| (m.physical.clone(), 0))
        .collect();
    let mut budget = 2048usize;
    while let Some((path, depth)) = stack.pop() {
        if budget == 0 || depth > 16 {
            break;
        }
        budget -= 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            files += 1;
            bytes = bytes.saturating_add(meta.len());
            if let Ok(modified) = meta.modified()
                && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
            {
                let ms = dur.as_millis().min(i64::MAX as u128) as i64;
                newest_ms = Some(newest_ms.map_or(ms, |prev| prev.max(ms)));
            }
        } else if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&path)
        {
            for entry in entries.flatten() {
                if budget == 0 {
                    break;
                }
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    (files, bytes, newest_ms)
}

#[cfg(test)]
mod tests {
    use super::prepare_review;
    use maltoria_saves::{
        Repository, Trigger,
        identity::{self, CatalogEntry, EntryKey, Work},
    };
    use std::fs;
    use uuid::Uuid;
    fn context(bottle: &std::path::Path, game: &std::path::Path) -> CatalogEntry {
        CatalogEntry {
            key: EntryKey {
                container: bottle.display().to_string(),
                entry: "game".into(),
            },
            work: Work {
                title: "One visual novel".into(),
                ..Default::default()
            },
            executable: None,
            game_directory: Some(game.into()),
            container_name: "local".into(),
            active_prefix: Some(bottle.into()),
            profile_user: Some("current-user".into()),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        }
    }
    fn switch(ctx: &mut CatalogEntry, bottle: &std::path::Path) {
        ctx.backend = "adv-run-custom".into();
        ctx.scope_path = Some(bottle.join("isolated/data"));
        ctx.profile_user = Some("Player".into());
        ctx.active_prefix = Some(bottle.join("isolated/data/wine64-prefix"));
    }
    #[test]
    fn selected_game_manual_preview_uses_current_runtime_before_first_launch() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("mapped-manual-{}", Uuid::new_v4()));
        let bottle = base.join("bottle");
        let app = bottle.join("game");
        let old = bottle.join("drive_c/users/current-user/AppData/Roaming/Vendor/Storage");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("slot"), b"archived").unwrap();
        let repo = Repository::open(base.join("repo")).unwrap();
        let mut ctx = context(&bottle, &app);
        let (wine, sources) =
            identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&old)).unwrap();
        let snap = repo
            .lock()
            .unwrap()
            .capture(&wine, &sources, Trigger::Manual, false, |_| Ok(()))
            .unwrap()
            .snapshot;
        fs::write(old.join("slot"), b"do not touch the old prefix").unwrap();
        switch(&mut ctx, &bottle);
        let dest = ctx
            .active_prefix
            .as_ref()
            .unwrap()
            .join("drive_c/users/Player/AppData/Roaming/Vendor/Storage");
        let plan = prepare_review(
            &repo,
            &ctx,
            &snap,
            None,
            std::slice::from_ref(&bottle),
            |container, physical| {
                assert_eq!(container, bottle);
                assert_eq!(physical, std::slice::from_ref(&dest));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(plan.request.locations[0].target, dest);
        assert!(!ctx.active_prefix.as_ref().unwrap().exists());
        assert!(identity::current(repo.root(), &ctx).unwrap().is_none());
        plan.apply(&repo, |_, _| Ok(())).unwrap();
        assert_eq!(fs::read(dest.join("slot")).unwrap(), b"archived");
        assert_eq!(
            fs::read(old.join("slot")).unwrap(),
            b"do not touch the old prefix"
        );
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn undo_uses_the_active_set_even_if_wine_and_hitode_share_one_bgi_file() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("mapped-shared-{}", Uuid::new_v4()));
        let bottle = base.join("bottle");
        let app = bottle.join("game");
        fs::create_dir_all(&app).unwrap();
        let file = app.join("bgi.gdb");
        fs::write(&file, b"history").unwrap();
        let repo = Repository::open(base.join("repo")).unwrap();
        let mut ctx = context(&bottle, &app);
        let (wine, sources) =
            identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&file)).unwrap();
        let snap = repo
            .lock()
            .unwrap()
            .capture(&wine, &sources, Trigger::Manual, false, |_| Ok(()))
            .unwrap()
            .snapshot;
        fs::write(&file, b"local-before-confirm").unwrap();
        switch(&mut ctx, &bottle);
        let (hitode, _) =
            identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&file)).unwrap();
        let req = prepare_review(
            &repo,
            &ctx,
            &snap,
            None,
            std::slice::from_ref(&bottle),
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(req.preview.changes().len(), 1);
        req.apply(&repo, |_, _| Ok(())).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"history");
        let undo = repo
            .list_snapshots()
            .unwrap()
            .into_iter()
            .find(|s| s.trigger == Trigger::Safety)
            .unwrap();
        assert_eq!(undo.game.set_id, hitode.set_id);
        assert_ne!(undo.game.set_id, wine.set_id);
        prepare_review(
            &repo,
            &ctx,
            &undo,
            None,
            std::slice::from_ref(&bottle),
            |_, _| Ok(()),
        )
        .unwrap()
        .apply(&repo, |_, _| Ok(()))
        .unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"local-before-confirm");
        fs::remove_dir_all(base).unwrap();
    }
}
