use super::*;
use crate::{
    cloud_archive::{atomic_json, read_json},
    controls::{dialog_footer, dialog_frame_pinned, dialog_header},
    saves::{self, Report, Status},
};
use maltoria_saves::{
    Repository,
    batch::Target,
    identity::{self, CatalogEntry, EntryKey, Registry},
    remote::StagedBackup,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};
mod handoff;
pub(crate) use handoff::Handoff;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct SaveSync {
    pub(crate) automatic: bool,
    restore: bool,
    #[serde(default)]
    preset_target: Option<String>,
    overrides: BTreeMap<String, bool>,
}

impl SaveSync {
    pub(crate) fn load() -> Self {
        saves::store_root()
            .ok()
            .and_then(|root| read_json(&root.join("sync.json"), 1 << 20).ok().flatten())
            .unwrap_or_default()
    }

    fn enabled(&self, key: &EntryKey) -> bool {
        self.overrides
            .get(&key.legacy_key())
            .copied()
            .unwrap_or(self.restore)
    }

    pub(crate) fn restore_enabled(&self) -> bool {
        self.restore
    }
}

enum ResumeOutcome {
    Skipped,
    Restored,
    RestoredAcrossBackend(String,String),
    Conflict(crate::views::save_restore::ConflictDetails),
    CustomMapping(String),
}

pub(crate) struct PendingLaunch {
    key: EntryKey,
    title: String,
    executable: Option<String>,
    failed: bool,
    overwriting: bool,
    uploading_local: bool,
    error_message: Option<String>,
    needs_reconnect: bool,
    conflict: Option<crate::views::save_restore::ConflictDetails>,
    custom_snapshot: Option<String>,
}

fn target(repo: &Repository, ctx: &CatalogEntry) -> io::Result<Option<Target>> {
    let Some((mut game, folders)) = identity::current(repo.root(), ctx)? else {
        return Ok(None);
    };
    if folders.is_empty() || identity::account_ambiguous(repo.root(), ctx)? {
        return Ok(None);
    }
    let registry = Registry::read(repo.root())?;
    let set = registry
        .installations
        .iter()
        .find(|i| i.id == game.install_id && i.key.as_ref() == Some(&ctx.key))
        .and_then(|i| i.sets.iter().find(|s| s.id == game.set_id))
        .ok_or(io::ErrorKind::NotFound)?;
    game.bindings.clone_from(&ctx.work.bindings);
    game.steam_app_id.clone_from(&ctx.work.launch_steam_app_id);
    let sources = set.sources_for_app(game.steam_app_id.as_deref())?;
    Ok(Some(Target {
        game,
        sources: Ok(sources),
    }))
}

fn open(last: &Remembered, offline: bool) -> io::Result<Remote> {
    last.reconnect(offline)?
        .open(matches!(last, Remembered::Webdav { limited: true, .. }))
}

pub(crate) fn deliver_exit(
    ctx: &CatalogEntry,
    offline: bool,
    mut probe: impl FnMut(&Path) -> io::Result<()>,
) -> Report {
    let mut delivery = None;
    let result = (|| -> io::Result<Status> {
        let repo = saves::store()?;
        let Some(target) = target(&repo, ctx)? else {
            return Ok(Status::Unconfigured);
        };
        let last = Remembered::load(repo.root()).ok_or(io::ErrorKind::NotConnected)?;
        let cancel = AtomicBool::new(false);
        let path = Path::new(&ctx.key.container);
        probe(path)?;
        let plan = StagedBackup::prepare(&repo, &[target], &cancel, |_| Ok(()), |_, _, _| {})?;
        let target_id = last.target_id()?;
        if plan.current_at(&target_id) {
            return Ok(Status::Current);
        }
        let remote = open(&last, offline)?;
        probe(path).map_err(|_| io::Error::other("runtime changed"))?;
        let (_, stats) = plan.deliver(&repo, &remote, &target_id, &cancel, &mut |_| {})?;
        delivery = Some(stats);
        Ok(Status::Created)
    })();
    Report {
        delivery,
        state: result.unwrap_or_else(|e| Status::Failed(e.into())),
        ..Default::default()
    }
}

fn resume(
    repo: &Repository,
    ctx: &CatalogEntry,
    offline: bool,
    known: &[PathBuf],
    preset_target: Option<&str>,
    mut probe: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<ResumeOutcome> {
    let Some(last) = Remembered::load(repo.root()) else {
        return Ok(ResumeOutcome::Skipped);
    };
    let binding = last.target_id()?;
    let configured=identity::configured_identity(repo.root(),ctx)?;
    let mut lookup=identity::presets::lookup_identity(ctx);
    if let Some((g,true))=&configured {
        if g.account.is_some() && g.account!=identity::mapping::known_account(ctx){return Ok(ResumeOutcome::Skipped)}
        lookup.account=g.account.clone();
        lookup.install_id=g.install_id.clone();lookup.set_id=g.set_id.clone();
    } else if preset_target!=Some(&binding) {return Ok(ResumeOutcome::Skipped)}
    let mut search_identity=lookup.clone();
    search_identity.account=identity::mapping::known_account(ctx);
    let remote = open(&last, offline)?;
    remote.distinct(repo)?;
    let since = if !lookup.set_id.is_empty() {
        repo.last_delivery(&lookup)?.map_or(0, |s| s.created_ms)
    } else {
        0
    };
    let Some((version, snapshot)) =
        remote.for_launch(repo, &device_id(repo)?, &search_identity, since)?
    else {
        return Ok(ResumeOutcome::Skipped);
    };
    // Import writes verified history only. Prepare the binding after import;
    // cancelling a conflict never configures the game or creates save paths.
    remote.retrieve_selection(repo, &version, Some(&snapshot.id))?;
    match crate::views::save_restore::resume_mapped(repo,ctx,&snapshot,&binding,known,&mut probe) {
        Ok(None) if identity::work_match::backend_review(&snapshot.game.backend,&ctx.backend)=>
            Ok(ResumeOutcome::RestoredAcrossBackend(snapshot.game.backend,ctx.backend.clone())),
        Ok(None) => Ok(ResumeOutcome::Restored),
        Ok(Some(conflict))=>Ok(ResumeOutcome::Conflict(conflict)),
        Err(e) if e.get_ref().is_some_and(|e|e.is::<identity::presets::UnboundCustom>())=>Ok(ResumeOutcome::CustomMapping(snapshot.id)),
        Err(e)=>Err(e),
    }
}

impl WhiskyApp {
    pub(super) fn disable_handoff(&mut self, cx: &mut Context<Self>) {
        if self.save_sync.preset_target.is_some() {
            self.edit_sync(
                |s| {
                    s.preset_target = None;
                    s.restore = false;
                    s.automatic = false;
                },
                cx,
            );
        }
    }

    fn edit_sync(&mut self, change: impl FnOnce(&mut SaveSync), cx: &mut Context<Self>) {
        let mut next = self.save_sync.clone();
        change(&mut next);
        match saves::store().and_then(|r| atomic_json(&r.root().join("sync.json"), &next)) {
            Ok(()) => self.save_sync = next,
            Err(e) => self.show_notice(saves::describe_error(&e), cx),
        }
        cx.notify();
    }

    pub(crate) fn sync_controls(&self, key: Option<EntryKey>, cx: &Context<Self>) -> Div {
        let t = &s().save_remote;
        let mut controls = col().gap(px(theme::SPACE_SM));
        let enabled = key
            .as_ref()
            .map_or(self.save_sync.restore, |k| self.save_sync.enabled(k));
        let line = |label, toggle: Switch| {
            row()
                .gap(px(theme::SPACE_SM))
                .items_center()
                .child(toggle)
                .child(muted(label))
        };
        if key.is_none()
            && self.save_sync.preset_target.as_ref().is_some_and(|target| {
                self.global_saves
                    .remembered()
                    .and_then(|d| d.target_id().ok())
                    .as_ref()
                    == Some(target)
            })
        {
            return controls.child(line(
                t.handoff_title,
                Switch::new("save-handoff")
                    .checked(self.save_sync.restore && self.save_sync.automatic)
                    .on_change(cx.listener(|this, on, _, cx| {
                        this.edit_sync(
                            |p| {
                                p.automatic = *on;
                                p.restore = *on;
                            },
                            cx,
                        )
                    })),
            ));
        }
        if let Some(key) = &key {
            let id = key.legacy_key();
            controls = controls.child(line(
                t.inherit_label,
                Switch::new("save-inherit")
                    .checked(!self.save_sync.overrides.contains_key(&id))
                    .on_change(cx.listener(move |this, on, _, cx| {
                        this.edit_sync(
                            |prefs| {
                                if *on {
                                    prefs.overrides.remove(&id);
                                } else {
                                    prefs.overrides.insert(id.clone(), enabled);
                                }
                            },
                            cx,
                        )
                    })),
            ));
        } else {
            controls = controls.child(line(
                t.auto_label,
                Switch::new("save-auto-delivery")
                    .checked(self.save_sync.automatic)
                    .disabled(!self.save_sync.automatic && self.global_saves.remembered().is_none())
                    .on_change(
                        cx.listener(|this, on, _, cx| this.edit_sync(|p| p.automatic = *on, cx)),
                    ),
            ));
        }
        controls.child(line(
            t.restore_label,
            Switch::new("save-resume")
                .checked(enabled)
                .disabled(
                    key.as_ref()
                        .is_some_and(|k| !self.save_sync.overrides.contains_key(&k.legacy_key())),
                )
                .on_change(cx.listener(move |this, on, _, cx| {
                    let target = if key.is_none() && *on {
                        this.global_saves
                            .remembered()
                            .and_then(|d| d.target_id().ok())
                    } else {
                        None
                    };
                    this.edit_sync(
                        |prefs| {
                            if let Some(k) = &key {
                                prefs.overrides.insert(k.legacy_key(), *on);
                            } else {
                                prefs.restore = *on;
                                if let Some(binding) = target {
                                    prefs.preset_target = Some(binding);
                                }
                            }
                        },
                        cx,
                    )
                })),
        ))
    }

    pub(crate) fn is_launching_with_saves(&self, container: &str, entry: &str) -> bool {
        self.pending_launch.as_ref().is_some_and(|p| {
            !p.failed && p.key.container == container && p.key.entry == entry
        })
    }

    pub(crate) fn launch_with_saves(
        &mut self,
        container: &str,
        entry: &str,
        title: &str,
        executable: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let key = EntryKey {
            container: container.into(),
            entry: entry.into(),
        };
        if !self.save_sync.enabled(&key)
            || self.demo
            || !self.service_available("library.saveContext")
        {
            self.dispatch_game_launch(container, entry, title, executable, cx);
            return;
        }
        if self.pending_launch.is_some() {
            self.show_notice(s().common.processing, cx);
            return;
        }
        self.pending_launch = Some(PendingLaunch {
            key: key.clone(),
            title: title.into(),
            executable: executable.map(str::to_owned),
            failed: false,
            overwriting: false,
            uploading_local: false,
            error_message: None,
            needs_reconnect: false,
            conflict: None,
            custom_snapshot: None,
        });
        self.show_notice(s().save_remote.check_notice, cx);
        let context = self.bridge.save_context(container, entry);
        let probe = self.bridge.restore_probe();
        let known = self
            .bottles
            .iter()
            .map(|b| PathBuf::from(&b.path))
            .collect::<Vec<_>>();
        let offline = self.offline();
        let preset_target = self.save_sync.preset_target.clone();
        let job = cx.background_executor().spawn(async move {
            let root = saves::store_root()?;
            if Remembered::load(&root).is_none()
                || (preset_target.is_none()
                    && !Registry::read(&root)?.installations.iter().any(|i| {
                        i.key.as_ref() == Some(&key)
                            && i.sets
                                .iter()
                                .any(|s| !s.imported_only && !s.locations.is_empty())
                    }))
            {
                return Ok(ResumeOutcome::Skipped);
            }
            let ctx = smol::future::race(async { context.recv().await.ok().flatten() }, async {
                smol::Timer::after(Duration::from_secs(15)).await;
                None
            })
            .await;
            let ctx = ctx
                .filter(|c| c.key == key)
                .ok_or(io::ErrorKind::NotConnected)?;
            resume(
                &saves::store()?,
                &ctx,
                offline,
                &known,
                preset_target.as_deref(),
                probe,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(ResumeOutcome::Skipped) => {
                    this.finish_save_launch(true, cx);
                }
                Ok(ResumeOutcome::RestoredAcrossBackend(old, new)) => {
                    this.finish_save_launch(true, cx);
                    this.show_success_notice(
                        format!("{} · {old} → {new}", s().save_remote.restored_notice),
                        cx,
                    );
                }
                Ok(ResumeOutcome::Restored) => {
                    this.finish_save_launch(true, cx);
                    this.show_success_notice(s().save_remote.restored_notice, cx);
                }
                Ok(ResumeOutcome::CustomMapping(snapshot)) => {
                    if let Some(p) = &mut this.pending_launch {
                        p.failed = true;
                        p.custom_snapshot = Some(snapshot);
                    }
                    cx.notify();
                }
                Ok(ResumeOutcome::Conflict(conflict)) => {
                    if let Some(pending) = &mut this.pending_launch {
                        pending.failed = true;
                        pending.conflict = Some(conflict);
                    }
                    cx.notify();
                }
                Err(error) => {
                    log_remote_error(&error);
                    let needs_reconnect = error.kind() == io::ErrorKind::NotConnected
                        || maltoria_saves::remote::cloud::persist::needs_reauthorization(&error)
                        || maltoria_saves::remote::cloud::GoogleAuthIssue::from_io(&error)
                            .is_some();
                    let message = remote_error_message(&error);
                    if let Some(pending) = &mut this.pending_launch {
                        pending.failed = true;
                        pending.conflict = None;
                        pending.needs_reconnect = needs_reconnect;
                        pending.error_message = Some(message);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn retry_launch_with_saves(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pending_launch.take() else {
            return;
        };
        self.launch_with_saves(
            &p.key.container,
            &p.key.entry,
            &p.title,
            p.executable.as_deref(),
            cx,
        );
    }

    pub(crate) fn restore_failed(&self) -> bool {
        self.pending_launch.as_ref().is_some_and(|p| p.failed)
    }

    pub(crate) fn finish_save_launch(&mut self, run: bool, cx: &mut Context<Self>) {
        let Some(p) = self.pending_launch.take() else {
            return;
        };
        if run
            && !self
                .runtime
                .entry(&p.key.entry)
                .is_some_and(|r| r.state.is_active())
            && (self
                .bottle_entries
                .get(&p.key.container)
                .is_some_and(|games| games.iter().any(|g| g.id == p.key.entry))
                || self
                    .games()
                    .iter()
                    .any(|g| g.container == p.key.container && g.id == p.key.entry))
        {
            self.dispatch_game_launch(
                &p.key.container,
                &p.key.entry,
                &p.title,
                p.executable.as_deref(),
                cx,
            );
        }
        cx.notify();
    }

    fn overwrite_and_launch(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_launch.as_mut() else {
            return;
        };
        if pending.overwriting || pending.uploading_local {
            return;
        }
        let Some(conflict) = pending.conflict.clone() else {
            return;
        };
        let ctx = conflict.context().clone();
        let rx = self.bridge.save_context(&ctx.key.container, &ctx.key.entry);
        pending.overwriting = true;
        let probe = self.bridge.restore_probe();
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let repo = saves::store()?;
            if rx.recv().await.ok().flatten().as_ref() != Some(&ctx) {
                return Err(io::Error::other(
                    "current game runtime changed; review again",
                ));
            }
            conflict.apply(&repo, probe)?;
            Ok::<(), io::Error>(())
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.finish_save_launch(true, cx);
                    this.show_success_notice(s().save_remote.restored_notice, cx);
                }
                Err(e) => {
                    if let Some(pending) = &mut this.pending_launch {
                        pending.overwriting = false;
                        pending.conflict = None;
                        pending.error_message = Some(saves::describe_error(&e));
                    }
                    this.show_error_notice(saves::describe_error(&e), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn keep_local_and_upload(&mut self, cx: &mut Context<Self>) {
        let offline = self.offline();
        let Some(pending) = self.pending_launch.as_mut() else {
            return;
        };
        if pending.overwriting || pending.uploading_local {
            return;
        }
        let Some(conflict) = pending.conflict.clone() else {
            return;
        };
        let ctx = conflict.context().clone();
        pending.uploading_local = true;
        let mut probe = self.bridge.restore_probe();
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let repo = saves::store()?;
            let last = Remembered::load(repo.root()).ok_or(io::ErrorKind::NotConnected)?;
            let container = Path::new(&ctx.key.container);
            probe(container)?;
            conflict.publish_binding(&repo)?;
            let target = conflict.keep_local_target();
            let cancel = AtomicBool::new(false);
            let plan = StagedBackup::prepare(&repo, &[target], &cancel, |_| Ok(()), |_, _, _| {})?;
            let target_id = last.target_id()?;
            let remote = open(&last, offline)?;
            probe(container).map_err(|_| io::Error::other("runtime changed"))?;
            let (_, stats) = plan.deliver(&repo, &remote, &target_id, &cancel, &mut |_| {})?;
            Ok::<_, io::Error>(stats)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(stats) => {
                    this.finish_save_launch(true, cx);
                    this.show_success_notice(delivery_notice(&stats), cx);
                }
                Err(e) => {
                    if let Some(pending) = &mut this.pending_launch {
                        pending.uploading_local = false;
                        pending.error_message = Some(remote_error_message(&e));
                    }
                    this.show_error_notice(remote_error_message(&e), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn restore_failure_dialog(&self, w: f32, h: f32, cx: &Context<Self>) -> Div {
        let pending = self.pending_launch.as_ref();
        let title = pending.map_or("", |p| p.title.as_str());
        let conflict = pending.and_then(|p| p.conflict.as_ref());
        let overwriting = pending.is_some_and(|p| p.overwriting);
        let uploading_local = pending.is_some_and(|p| p.uploading_local);
        let busy = overwriting || uploading_local;
        let error_message = pending.and_then(|p| p.error_message.clone());
        let needs_reconnect = pending.is_some_and(|p| p.needs_reconnect);
        let t = &s().save_remote;
        let sr = &s().save_restore;
        let motion = self.motion_enabled(cx);
        let custom = pending.and_then(|p| {
            p.custom_snapshot
                .as_ref()
                .map(|id| (id.clone(), p.key.clone()))
        });
        let format_ts = |ms: i64| {
            chrono::DateTime::from_timestamp_millis(ms)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| s().common.unknown.to_owned())
        };
        let dialog_size = if conflict.is_some() {
            (620_f32.min(w - 48.), 420_f32.min(h - 48.))
        } else {
            (500_f32.min(w - 48.), 280_f32.min(h - 48.))
        };
        dialog_frame_pinned("save-launch-failure", dialog_size, (w, h), |card| {
            let mut body = col().gap(px(theme::SPACE_LG));
            if let Some(c) = conflict {
                let cloud_time = format_ts(c.cloud_created_ms);
                let local_time = c
                    .local_modified_ms
                    .map(format_ts)
                    .unwrap_or_else(|| s().common.unknown.to_owned());
                let cloud_metrics = t.files_and_size(
                    &c.cloud_file_count.to_string(),
                    &format_bytes_human(c.cloud_bytes),
                );
                let local_metrics = t.files_and_size(
                    &c.local_file_count.to_string(),
                    &format_bytes_human(c.local_bytes),
                );
                let cloud_newer = c
                    .local_modified_ms
                    .is_none_or(|local_ms| c.cloud_created_ms >= local_ms);

                let mut cloud_card = crate::controls::ComparisonCard::new(
                    "conflict-cloud-card",
                    t.cloud_copy_title,
                )
                .icon("cloud")
                .timestamp(cloud_time.clone())
                .metric(cloud_metrics)
                .highlighted(cloud_newer)
                .motion(motion);
                if let Some((from, to)) = c.backend_change() {
                    cloud_card = cloud_card.detail(format!("{from} → {to}"));
                }

                let mut local_card = crate::controls::ComparisonCard::new(
                    "conflict-local-card",
                    t.local_copy_title,
                )
                .icon("hard-drive")
                .timestamp(local_time)
                .metric(local_metrics)
                .highlighted(!cloud_newer)
                .motion(motion);
                for path in c.target_paths().into_iter().take(2) {
                    local_card = local_card.detail(path);
                }

                let mut diff = crate::controls::RiskDiffSummary::new()
                    .safety_badge(sr.safety_copy_guaranteed);
                if c.add_count > 0 {
                    diff = diff.added(format!("+{} {}", c.add_count, s().common.add));
                }
                if c.replace_count > 0 {
                    diff = diff.replaced(format!("↻ {} {}", c.replace_count, sr.replace));
                }

                body = body
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .items_stretch()
                            .child(cloud_card)
                            .child(local_card),
                    )
                    .child(diff);
                if let Some(pair) = c.candidate_label() {
                    body = body.child(
                        crate::controls::AlertBanner::new(
                            "conflict-candidate-note",
                            crate::controls::CalloutTone::Info,
                            format!("{}: {pair}", s().save_identity.choose_target),
                        )
                        .compact(true)
                        .motion(motion),
                    );
                }
                if c.changed_bindings() {
                    body = body.child(
                        crate::controls::AlertBanner::new(
                            "conflict-relink-note",
                            crate::controls::CalloutTone::Warning,
                            s().save_identity.relink,
                        )
                        .compact(true)
                        .motion(motion),
                    );
                }
                if let Some(msg) = &error_message {
                    body = body.child(
                        crate::controls::AlertBanner::new(
                            "conflict-error-banner",
                            crate::controls::CalloutTone::Danger,
                            msg.clone(),
                        )
                        .compact(true)
                        .motion(motion),
                    );
                }
            } else if custom.is_some() {
                body = body.child(
                    crate::controls::AlertBanner::new(
                        "launch-custom-mapping",
                        crate::controls::CalloutTone::Info,
                        s().saves.pin_hint,
                    )
                    .motion(motion),
                );
            } else {
                let reason = error_message.unwrap_or_else(|| t.failure_detail.to_owned());
                let mut banner = crate::controls::AlertBanner::new(
                    "launch-sync-error",
                    crate::controls::CalloutTone::Warning,
                    reason,
                )
                .title(t.failure_detail)
                .motion(motion);
                if needs_reconnect {
                    banner = banner.action(
                        Button::new("launch-sync-reconnect")
                            .small()
                            .primary()
                            .icon(icon("cloud", theme::ICON_SM))
                            .label(t.reconnect_action)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.finish_save_launch(false, cx);
                                this.open_global_saves(cx);
                                this.navigate_saves(
                                    crate::views::global_saves::Tab::Remote,
                                    cx,
                                );
                            })),
                    );
                }
                banner = banner.action(
                    Button::new("launch-sync-retry")
                        .small()
                        .ghost()
                        .icon(icon("refresh-cw", theme::ICON_SM))
                        .label(s().common.retry)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.retry_launch_with_saves(cx);
                        })),
                );
                body = body.child(banner);
            }

            let mut footer = dialog_footer()
                .child(
                    Button::new("save-cancel-launch")
                        .label(s().common.cancel)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.finish_save_launch(false, cx)
                        })),
                )
                .child(
                    Button::new("save-continue-launch")
                        .label(if conflict.is_some() {
                            t.launch_local
                        } else {
                            s().runtime.launch
                        })
                        .disabled(busy)
                        .when(conflict.is_none() && custom.is_none(), |b| b.primary())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.finish_save_launch(true, cx)
                        })),
                );
            if let Some((id, key)) = custom {
                footer = footer.child(
                    Button::new("choose-custom-location")
                        .primary()
                        .label(s().save_identity.assign_folders)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.finish_save_launch(false, cx);
                            this.show_imported_saves_for(
                                vec![id.clone()],
                                Some(key.clone()),
                                cx,
                            );
                        })),
                );
            }
            if conflict.is_some() {
                footer = footer
                    .child(
                        Button::new("save-keep-local-upload")
                            .label(if uploading_local {
                                t.uploading_local_progress
                            } else {
                                t.keep_local_upload
                            })
                            .disabled(busy || self.offline())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keep_local_and_upload(cx)
                            })),
                    )
                    .child(
                        Button::new("save-overwrite-launch")
                            .primary()
                            .label(if overwriting {
                                t.overwrite_progress
                            } else if conflict.is_some_and(|c| c.replace_count == 0) {
                                t.confirm_restore_launch
                            } else {
                                t.overwrite_and_launch
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.overwrite_and_launch(cx)
                            })),
                    );
            }
            card.child(dialog_header(title.to_owned()))
                .child(
                    div()
                        .id("save-restore-review-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(theme::SPACE_2XL))
                        .child(body),
                )
                .child(footer)
        })
    }
}
