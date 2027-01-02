//! A sign-in can read the catalog, but never binds a path or imports a game.
//! Only a later launch, with a new bridge context, can perform the restore.
use super::*;
use identity::presets::{self, Preset};
use uuid::Uuid;

pub(crate) struct Handoff {
    id: Uuid,
    provider: Provider,
    destination: Remembered,
    phase: Phase,
}

enum Phase {
    Checking,
    Failed,
    Ready(Summary),
}

#[derive(Default)]
struct Summary {
    total: usize,
    installed: usize,
    manual: Vec<(EntryKey, String)>,
    folders: BTreeMap<String, Vec<PathBuf>>,
}

fn summarize(repo: &Repository, presets: &[Preset], entries: &[CatalogEntry]) -> Summary {
    let mut summary = Summary {
        total: presets.len(),
        ..Default::default()
    };
    for ctx in entries {
        use identity::work_match::{classify,compatible_histories,WorkMatch};
        let mut lookup=presets::lookup_identity(ctx);
        if let Ok(Some((g,_)))=identity::current(repo.root(),ctx) && g.account==lookup.account {
            lookup.install_id=g.install_id;lookup.set_id=g.set_id;
        }
        let account=identity::mapping::known_account(ctx);
        let rank_of=|p:&Preset| {
            let mut local=lookup.clone();
            local.account=if p.game.account.is_some(){account.clone()}else{None};
            classify(&p.game,&local)
        };
        let Some(rank)=presets.iter().map(rank_of).max() else {continue};
        if rank<WorkMatch::Candidate {continue;}
        let top:Vec<_>=presets.iter().filter(|p|if rank.automatic(){rank_of(p).automatic()}else{rank_of(p)==rank}).collect();
        let p=*top.iter().max_by_key(|p|p.created_ms).unwrap();
        summary.installed+=1;
        if rank.automatic() && compatible_histories(top.iter().map(|p|&p.game))
            && let Ok(paths)=presets::plan(repo.root(),ctx,p) {
            summary.folders.insert(ctx.key.legacy_key(), paths);
        }else{
            summary.manual.push((ctx.key.clone(),format!("{} ↔ {}",ctx.work.title,p.game.title)));
        }
    }
    summary
}

impl WhiskyApp {
    pub(crate) fn cloud_folder_presets(&self, key: &saves::GameKey) -> &[PathBuf] {
        let Some(Handoff {
            phase: Phase::Ready(s),
            ..
        }) = &self.save_handoff
        else {
            return &[];
        };
        let key = EntryKey {
            container: key.container.clone(),
            entry: key.id.clone(),
        };
        s.folders
            .get(&key.legacy_key())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn cancel_save_discovery(&mut self, provider: Provider) {
        if self
            .save_handoff
            .as_ref()
            .is_some_and(|h| h.provider == provider)
        {
            self.save_handoff = None;
        }
    }

    pub(crate) fn discover_cloud_saves(&mut self, session: Session, cx: &mut Context<Self>) {
        let destination = Remembered::of(&Destination::Cloud(session.clone()), false);
        self.start_save_discovery(session.provider(), destination, Some(session), cx);
    }

    pub(crate) fn check_save_account(
        &mut self,
        provider: Provider,
        account: String,
        cx: &mut Context<Self>,
    ) {
        let account = Some(account);
        let destination = match provider {
            Provider::GoogleDrive => Remembered::GoogleDrive { account },
            Provider::OneDrive => Remembered::OneDrive { account },
        };
        self.start_save_discovery(provider, destination, None, cx);
    }

    fn start_save_discovery(
        &mut self,
        provider: Provider,
        destination: Remembered,
        session: Option<Session>,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.offline() {
            return;
        }
        let id = Uuid::new_v4();
        self.save_handoff = Some(Handoff {
            id,
            provider,
            destination: destination.clone(),
            phase: Phase::Checking,
        });
        let catalog = cx.background_executor().spawn(async move {
            let session = match session {
                Some(session) => session,
                None => match destination.reconnect(false)? {
                    Destination::Cloud(s) => s,
                    _ => return Err(io::ErrorKind::InvalidInput.into()),
                },
            };
            Remembered::first_login(session.clone())?;
            let repo = saves::store()?;
            let remote = Remote::cloud(session, None)?;
            let presets = remote.continuations_cached(&repo, &device_id(&repo)?)?;
            Ok::<_, io::Error>((repo, presets))
        });
        cx.spawn(async move |this, cx| {
            let current = |app: &WhiskyApp| {
                !app.offline() && app.save_handoff.as_ref().is_some_and(|h| h.id == id)
            };
            let result = match catalog.await {
                Ok((repo, presets)) => {
                    let Ok(Some(keys)) = this.update(cx, |app, _| {
                        current(app).then(|| {
                            app.games()
                                .iter()
                                .filter(|g| {
                                    !g.is_launcher
                                        && !g.container.is_empty()
                                        && crate::model::cloud_work_id(&g.id).is_none()
                                })
                                .map(|g| EntryKey {
                                    container: g.container.clone(),
                                    entry: g.id.clone(),
                                })
                                .collect::<Vec<_>>()
                        })
                    }) else {
                        return;
                    };
                    let mut entries = Vec::new();
                    // Queue at most one context lookup at a time so a large
                    // library cannot monopolize the launch command queue.
                    if !presets.is_empty() {
                        for key in keys {
                            let Ok(Some(rx)) = this.update(cx, |app, _| {
                                current(app)
                                    .then(|| app.bridge.save_context(&key.container, &key.entry))
                            }) else {
                                return;
                            };
                            let response =
                                smol::future::race(async { rx.recv().await.ok() }, async {
                                    smol::Timer::after(Duration::from_secs(15)).await;
                                    None
                                })
                                .await;
                            match response {
                                Some(Some(ctx)) if ctx.key == key => entries.push(ctx),
                                Some(_) => (),
                                None => break,
                            }
                        }
                    }
                    let summary = cx
                        .background_executor()
                        .spawn(async move { summarize(&repo, &presets, &entries) })
                        .await;
                    Phase::Ready(summary)
                }
                Err(_) => Phase::Failed,
            };
            let _ = this.update(cx, |app, cx| {
                if !current(app) {
                    return;
                }
                if let Some(h) = &mut app.save_handoff {
                    h.phase = result;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn accept_handoff(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(h) = self
            .save_handoff
            .as_ref()
            .filter(|h| h.id == id && matches!(h.phase, Phase::Ready(_)))
        else {
            return;
        };
        if self.offline() || self.save_remote_in_flight.is_some() {
            return;
        }
        let destination = h.destination.clone();
        let result = (|| -> io::Result<_> {
            let repo = saves::store()?;
            let _guard = repo.lock()?;
            let binding = destination.target_id()?;
            destination.save(repo.root())?;
            if matches!(
                destination,
                Remembered::GoogleDrive { .. } | Remembered::OneDrive { .. }
            ) {
                let _ = crate::cloud_preferences::CloudPreferences::enable_remember_login_for_cloud_saves();
            }
            Ok(binding)
        })();
        match result {
            Err(e) => self.show_error_notice(saves::describe_error(&e), cx),
            Ok(binding) => {
                self.global_saves.set_remembered(Some(destination));
                self.edit_sync(
                    |s| {
                        s.preset_target = Some(binding);
                        s.restore = true;
                        s.automatic = true;
                    },
                    cx,
                );
                self.refresh_cloud_accounts(cx);
                self.show_success_notice(s().save_remote.handoff_title, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn save_handoff_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let handoff = self.save_handoff.as_ref()?;
        let id = handoff.id;
        let t = &s().save_remote;
        let mut body = col().gap(px(theme::SPACE_MD));
        let mut actions = row().items_center().flex_wrap().gap(px(theme::SPACE_SM));
        match &handoff.phase {
            Phase::Checking => {
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(Spinner::new())
                        .child(muted(t.check_notice)),
                )
            }
            Phase::Failed => body = body.child(muted(t.failed_hint)),
            Phase::Ready(summary) => {
                if summary.total == 0 {
                    body = body.child(muted(t.empty_hint));
                } else {
                    body = body.child(muted(t.handoff_counts(
                        &(summary.installed - summary.manual.len()).to_string(),
                        &summary.installed.to_string(),
                        &summary.manual.len().to_string(),
                        &summary.total.to_string(),
                    )));
                }
                for (n, (key, title)) in summary.manual.iter().enumerate() {
                    let key = saves::GameKey {
                        container: key.container.clone(),
                        id: key.entry.clone(),
                    };
                    body = body.child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .child(div().flex_1().truncate().child(title.clone()))
                            .child(
                                Button::new(("cloud-pin", n))
                                    .small()
                                    .label(s().saves.pin)
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if app.settings {
                                            app.close_settings(Some(window), cx);
                                        }
                                        app.open_preview_sheet(
                                            PreviewSheet::Saves(key.clone()),
                                            cx,
                                        );
                                    })),
                            ),
                    );
                }
                body = body.child(muted(t.handoff_detail));
                let enabled =
                    self.save_sync.restore
                        && self.save_sync.automatic
                        && self.save_sync.preset_target.as_ref().is_some_and(|p| {
                            handoff.destination.target_id().as_ref().ok() == Some(p)
                        });
                actions = actions.child(
                    Button::new("enable-cloud-handoff")
                        .primary()
                        .label(if enabled {
                            s().common.enabled
                        } else {
                            t.handoff_enable
                        })
                        .disabled(enabled || self.offline() || self.save_remote_in_flight.is_some())
                        .on_click(cx.listener(move |app, _, _, cx| app.accept_handoff(id, cx))),
                );
            }
        }
        actions = actions.child(
            Button::new("dismiss-cloud-handoff")
                .ghost()
                .label(s().common.close)
                .on_click(cx.listener(|app, _, _, cx| {
                    app.save_handoff = None;
                    cx.notify();
                })),
        );
        let account = match &handoff.destination {
            Remembered::GoogleDrive { account } | Remembered::OneDrive { account } => {
                account.as_deref().unwrap_or_default()
            }
            _ => "",
        };
        let subtitle = format!("{} · {account}", handoff.destination.label());
        Some(
            section_card(t.handoff_title, Some(subtitle.into()), body.child(actions))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AtomicBool, CatalogEntry, EntryKey, Remembered, Remote, Repository, StagedBackup, Target,
        Uuid, device_id, identity, resume, summarize,
    };
    use std::fs;

    #[test]
    fn cross_provider_bgi_conflict_is_previewed_once_and_restores_only_reviewed_files() {
        let base=std::env::temp_dir().canonicalize().unwrap().join(format!("handoff-file-{}",Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        let sender=Repository::open(base.join("sender")).unwrap();
        let receiver=Repository::open(base.join("receiver")).unwrap();
        let from=base.join("old");let to=base.join("new");
        let old=from.join("install");let new=to.join("install");
        fs::create_dir_all(old.join("Vendor/Progress")).unwrap();fs::create_dir_all(&new).unwrap();
        fs::write(old.join("bgi.gdb"),b"cloud").unwrap();
        fs::write(old.join("Vendor/Progress/slot"),b"nested").unwrap();
        fs::write(new.join("bgi.gdb"),b"local").unwrap();
        fs::write(new.join("asset.arc"),b"keep").unwrap();
        let mut ctx=CatalogEntry{key:EntryKey{container:from.display().to_string(),entry:"VN".into()},
            work:identity::Work{title:"Original on A".into(),original_title:Some(" Ｆorest ".into()),
                bindings:[("vndb".into(),"v1".into())].into(),..Default::default()},
            executable:None,profile_user: None, active_prefix:Some(from.clone()),game_directory:Some(old.clone()),container_name:"old".into(),
            scope_path:None,backend:"wine".into(),account:None};
        let (game,sources)=identity::resolve_current(sender.root(),&ctx,&[old.join("bgi.gdb"),old.join("Vendor/Progress")]).unwrap();
        let plan=StagedBackup::prepare(&sender,&[Target{game,sources:Ok(sources)}],&AtomicBool::new(false),|_|Ok(()),|_,_,_|{}).unwrap();
        let external=base.join("external");fs::create_dir(&external).unwrap();let remote=Remote::folder(&external).unwrap();
        let destination=Remembered::Folder{path:external};let binding=destination.target_id().unwrap();
        plan.deliver(&sender,&remote,&binding,&AtomicBool::new(false),&mut |_|{}).unwrap();destination.save(receiver.root()).unwrap();
        ctx.key.container=to.display().to_string();ctx.backend="adv-run".into();ctx.scope_path=Some(to.join("scope"));
        ctx.active_prefix=Some(to.join("scope/wine64-prefix"));ctx.game_directory=Some(new.clone());
        ctx.work.title="Another display name".into();ctx.work.original_title=Some("forest".into());
        ctx.work.bindings=[("bangumi".into(),"456".into())].into();
        let run=||resume(&receiver,&ctx,false,std::slice::from_ref(&to),Some(&binding),|_|Ok(())).unwrap();
        let super::super::ResumeOutcome::Conflict(review)=run() else{panic!("expected a preview")};
        assert_eq!(review.replace_count,1);
        assert!(!new.join("Vendor").exists());
        assert!(identity::current(receiver.root(),&ctx).unwrap().is_none());
        fs::write(new.join("bgi.gdb"),b"changed after preview").unwrap();
        assert!(review.apply(&receiver,|_|Ok(())).is_err(),"approval stays bound to the old bytes");
        let super::super::ResumeOutcome::Conflict(review)=run() else{panic!("expected another preview")};
        review.apply(&receiver,|_|Ok(())).unwrap();
        assert_eq!(fs::read(new.join("bgi.gdb")).unwrap(),b"cloud");
        assert_eq!(fs::read(new.join("Vendor/Progress/slot")).unwrap(),b"nested");
        assert_eq!(fs::read(new.join("asset.arc")).unwrap(),b"keep");
        assert!(receiver.list_snapshots().unwrap().iter().any(|s|s.trigger==maltoria_saves::Trigger::Safety));
        assert!(matches!(run(),super::super::ResumeOutcome::Skipped));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn discovery_is_read_only_and_first_launch_restores_to_the_new_profile() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("handoff-{}", Uuid::new_v4()));
        let sender = Repository::open(base.join("a")).unwrap();
        let receiver = Repository::open(base.join("b")).unwrap();
        let external = base.join("shared");
        fs::create_dir(&external).unwrap();
        let old = base.join("old/drive_c/users/old-user/Documents/Sample");
        let bottle = base.join("new");
        let docs = bottle.join("drive_c/users/new-user/Documents");
        let local = docs.join("Sample");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&docs).unwrap();
        fs::write(old.join("slot.sav"), b"remote progress").unwrap();
        let mut ctx = CatalogEntry {
            key: EntryKey {
                container: base.join("old").display().to_string(),
                entry: "steam:42".into(),
            },
            work: identity::Work {
                title: "Sample".into(),
                launch_steam_app_id: Some("42".into()),
                ..Default::default()
            },
            container_name: "test".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: None,
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let (game, sources) = identity::resolve_current(sender.root(), &ctx, &[old]).unwrap();
        let plan = StagedBackup::prepare(
            &sender,
            &[Target {
                game,
                sources: Ok(sources),
            }],
            &AtomicBool::new(false),
            |_| Ok(()),
            |_, _, _| {},
        )
        .unwrap();
        let remote = Remote::folder(&external).unwrap();
        let destination = Remembered::Folder { path: external };
        let binding = destination.target_id().unwrap();
        plan.deliver(
            &sender,
            &remote,
            &binding,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        destination.save(receiver.root()).unwrap();
        ctx.key.container = bottle.display().to_string();
        let catalog = remote
            .continuations(&device_id(&receiver).unwrap())
            .unwrap();
        let summary = summarize(&receiver, &catalog, std::slice::from_ref(&ctx));
        assert_eq!(
            (summary.total, summary.installed, summary.manual.len()),
            (1, 1, 0)
        );
        assert_eq!(summary.folders[&ctx.key.legacy_key()], [local.clone()]);
        let launch = |target: &str| {
            resume(
                &receiver,
                &ctx,
                false,
                std::slice::from_ref(&bottle),
                Some(target),
                |_| Ok(()),
            )
            .unwrap()
        };
        assert!(matches!(launch("different-account"), super::super::ResumeOutcome::Skipped));
        assert!(receiver.list_snapshots().unwrap().is_empty());
        assert!(identity::current(receiver.root(), &ctx).unwrap().is_none());
        assert!(!local.exists());
        assert!(matches!(launch(&binding), super::super::ResumeOutcome::Restored));
        assert_eq!(
            fs::read(local.join("slot.sav")).unwrap(),
            b"remote progress"
        );
        assert!(matches!(launch(&binding), super::super::ResumeOutcome::Skipped));
        fs::remove_dir_all(base).unwrap();
    }
}
