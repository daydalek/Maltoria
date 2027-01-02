//! A single entry point for global, per-game and quick-setup automation.
//! A switch changes only after its concrete destination survives a restart.
use super::*;
use crate::cloud_preferences::CloudPreferences;
use maltoria_saves::remote::cloud::persist;

#[derive(Clone)]
pub(super) enum Enable {
    Backup,
    Inherit(String),
    Restore(Option<EntryKey>),
    Both,
    Repair,
}
impl Enable {
    fn apply(&self, prefs: &mut SaveSync, binding: String) {
        prefs.preset_target = Some(binding);
        match self {
            Self::Repair => (),
            Self::Inherit(k) => {
                prefs.overrides.remove(k);
            }
            Self::Backup => prefs.automatic = true,
            Self::Restore(Some(k)) => {
                prefs.overrides.insert(k.legacy_key(), true);
            }
            Self::Restore(None) => prefs.restore = true,
            Self::Both => {
                prefs.restore = true;
                prefs.automatic = true;
            }
        }
    }
}
#[derive(Clone)]
pub(super) struct Pending {
    change: Enable,
    destination: Option<Remembered>,
    busy: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::views::save_remote) enum Issue {
    Target,
    Consent,
    Account,
    Context,
    Webdav,
    Offline,
}
impl Issue {
    fn label(self) -> &'static str {
        let t = &s().save_remote;
        match self {
            Self::Target => t.setup_target,
            Self::Consent => t.persist_consent,
            Self::Account => t.restore_account_mismatch,
            Self::Context => t.context_unavailable,
            Self::Webdav => t.automatic_webdav_password,
            Self::Offline => t.error_network,
        }
    }
}
impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}
impl std::error::Error for Issue {}
pub(in crate::views::save_remote) fn issue(reason: Issue) -> io::Error {
    io::Error::other(reason)
}
pub(in crate::views::save_remote) fn specific(e: &io::Error) -> Option<&'static str> {
    if let Some(reason) = e.get_ref().and_then(|r| r.downcast_ref::<Issue>()) {
        Some(reason.label())
    } else if persist::store_unavailable(e) {
        Some(s().save_remote.credential_store_failed)
    } else {
        None
    }
}
pub(super) fn configuration_error(e: &io::Error) -> bool {
    matches!(
        e.get_ref().and_then(|r| r.downcast_ref::<Issue>()),
        Some(Issue::Target | Issue::Consent | Issue::Webdav)
    ) || persist::store_unavailable(e)
        || persist::needs_reauthorization(e)
}

impl SaveSync {
    pub(super) fn any_enabled(&self) -> bool {
        self.automatic || self.restore || self.overrides.values().any(|v| *v)
    }
    pub(crate) fn setup_problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }
    pub(crate) fn checked_for(&self, key: &saves::GameKey) -> bool {
        self.verified
            && self.problem.is_none()
            && (self.automatic
                || self.enabled(&EntryKey {
                    container: key.container.clone(),
                    entry: key.id.clone(),
                }))
    }
}
impl WhiskyApp {
    pub(crate) fn check_sync_on_startup(&mut self, cx: &mut Context<Self>) {
        if !self.save_sync.any_enabled() || self.save_sync.setup.is_some() {
            return;
        }
        self.save_sync.verified = false;
        self.save_sync.generation = self.save_sync.generation.wrapping_add(1);
        let generation = self.save_sync.generation;
        let binding = self.save_sync.preset_target.clone();
        let offline = self.offline();
        let root = self.global_store_root();
        let task = cx.background_executor().spawn(async move {
            let last = Remembered::try_load(&root?)?.ok_or_else(|| issue(Issue::Target))?;
            if Some(last.target_id()?) != binding {
                return Err(issue(Issue::Target));
            }
            last.check_automatic(offline, false)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.save_sync.generation != generation {
                    return;
                }
                this.save_sync.verified = result.is_ok();
                this.save_sync.problem = result.err().map(|e| remote_error_message(&e));
                cx.notify();
            });
        })
        .detach()
    }

    pub(crate) fn reconnect_save_automation(&mut self, cx: &mut Context<Self>) {
        let remembered = match self
            .global_store_root()
            .and_then(|r| Remembered::try_load(&r))
        {
            Ok(value) => value,
            Err(e) => {
                self.show_error_notice(remote_error_message(&e), cx);
                return;
            }
        };
        // Repair the existing settings, not every global switch. An account
        // changed since setup must be explicitly selected again.
        let destination = self
            .save_sync
            .setup
            .as_ref()
            .and_then(|p| p.destination.clone())
            .or_else(|| remembered.filter(|d| self.save_sync.check_target(d).is_ok()));
        if self.save_sync.setup.is_none() && self.save_sync.any_enabled() {
            self.save_sync.setup = Some(Pending {
                change: Enable::Repair,
                destination: destination.clone(),
                busy: false,
            });
        }
        self.open_global_saves(cx);
        self.navigate_saves(crate::views::global_saves::Tab::Remote, cx);
        if let Some(provider) = destination.as_ref().and_then(Remembered::provider) {
            self.connect_save_cloud(provider, cx);
        }
    }

    pub(in crate::views::save_remote) fn save_automation_reconnected(
        &mut self,
        session: &Session,
        cx: &mut Context<Self>,
    ) {
        let dst = Remembered::of(&Destination::Cloud(session.clone()), false);
        if let Some(p) = &self.save_sync.setup
            && !p.busy
            && p.destination.as_ref() == Some(&dst)
            && session.remembered()
        {
            self.request_save_automation(p.change.clone(), Some(dst), false, cx);
        } else {
            self.check_sync_on_startup(cx);
        }
    }
    pub(super) fn request_save_automation(
        &mut self,
        change: Enable,
        chosen: Option<Remembered>,
        consent: bool,
        cx: &mut Context<Self>,
    ) {
        let destination = match chosen.map(Some).map(Ok).unwrap_or_else(|| {
            self.global_store_root()
                .and_then(|r| Remembered::try_load(&r))
        }) {
            Ok(dst) => dst,
            Err(e) => {
                self.show_error_notice(remote_error_message(&e), cx);
                return;
            }
        };
        self.save_sync.generation = self.save_sync.generation.wrapping_add(1);
        let generation = self.save_sync.generation;
        self.save_sync.setup = Some(Pending {
            change: change.clone(),
            destination: destination.clone(),
            busy: false,
        });
        let Some(destination) = destination else {
            self.open_global_saves(cx);
            self.navigate_saves(crate::views::global_saves::Tab::Remote, cx);
            cx.notify();
            return;
        };
        if destination.provider().is_some() && !consent && !CloudPreferences::load().remember_login
        {
            cx.notify();
            return;
        }
        if let Some(p) = &mut self.save_sync.setup {
            p.busy = true;
        }
        let offline = self.offline();
        let dst = destination.clone();
        let task = cx.background_executor().spawn(async move {
            if consent && dst.provider().is_some() {
                CloudPreferences::enable_remember_login_for_cloud_saves()?;
            }
            dst.check_automatic(offline, consent)?;
            dst.target_id()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.save_sync.generation != generation {
                    return;
                }
                let result = result.and_then(|binding| {
                    let repo = Repository::open(this.global_store_root()?)?;
                    if let Remembered::Folder { path } = &destination {
                        Remote::folder(path)?.distinct(&repo)?;
                    }
                    let _lock = repo.lock()?;
                    let mut next = this.save_sync.clone();
                    change.apply(&mut next, binding);
                    destination.save(repo.root())?;
                    atomic_json(&repo.root().join("sync.json"), &next)?;
                    next.problem = None;
                    next.verified = true;
                    next.setup = None;
                    this.save_sync = next;
                    this.global_saves.set_remembered(Some(destination.clone()));
                    Ok(())
                });
                if let Err(e) = result {
                    if let Some(p) = &mut this.save_sync.setup {
                        p.busy = false;
                    }
                    let message = remote_error_message(&e);
                    this.save_sync.problem = Some(message.clone());
                    this.save_sync.verified = false;
                    this.show_error_notice(message, cx);
                } else {
                    if destination.provider().is_some() {this.refresh_cloud_accounts(cx);}
                    this.show_success_notice(s().save_remote.sync_configured, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }

    pub(in crate::views::save_remote) fn sync_setup_controls(
        &self,
        on_destination: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let t = &s().save_remote;
        let reconnect = || {
            Button::new("repair-automatic-save-account")
                .small()
                .label(t.reconnect_action)
                .on_click(cx.listener(|app, _, _, cx| app.reconnect_save_automation(cx)))
        };
        let Some(p) = &self.save_sync.setup else {
            return self.save_sync.problem.as_ref().map(|message| {
                col()
                    .gap(px(theme::SPACE_SM))
                    .child(muted(message.clone()))
                    .child(reconnect())
                    .into_any_element()
            });
        };
        if p.busy {
            return Some(muted(t.check_notice).into_any_element());
        }
        let dst = if on_destination {
            self.save_remote
                .destination
                .as_ref()
                .map(|d| Remembered::of(d, self.save_remote.limited))
                .or(p.destination.clone())
        } else {
            p.destination.clone()
        };
        let change = p.change.clone();
        let mut v = col().gap(px(theme::SPACE_SM));
        if let Some(dst) = dst {
            v = v
                .child(muted(dst.label()))
                .child(muted(if dst.provider().is_some() {
                    t.persist_consent
                } else {
                    t.destination_step
                }))
                .child(
                    Button::new("accept-automatic-save-destination")
                        .primary()
                        .label(if dst.provider().is_some() {
                            t.remember_and_enable
                        } else {
                            t.handoff_enable
                        })
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.request_save_automation(change.clone(), Some(dst.clone()), true, cx)
                        })),
                );
        } else {
            v = v.child(muted(t.setup_target))
        }
        if let Some(problem) = &self.save_sync.problem {
            v = v.child(muted(problem.clone())).child(reconnect())
        }
        Some(
            v.child(
                Button::new("cancel-automatic-save-setup")
                    .ghost()
                    .label(s().common.cancel)
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.save_sync.setup = None;
                        cx.notify()
                    })),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Enable, Issue, Remembered, Repository, EntryKey, Path, SaveSync, WhiskyApp, saves};
    #[gpui_kit::test]
    fn per_game_setup_opens_the_destination_picker_and_survives_restart(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        per_game_setup_opens_the_destination_picker_and_survives_restart_scenario(cx);
    }

    fn per_game_setup_opens_the_destination_picker_and_survives_restart_scenario(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let win = cx.add_window(|w, cx| {
            WhiskyApp::new_with_bridge(
                w,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let root = base.join("repo");
        Repository::open(&root).unwrap();
        let key = EntryKey {
            container: "/bottle".into(),
            entry: "one-game".into(),
        };
        win.update(cx, |app, _, cx| {
            app.global_saves.use_fixture(root.clone());
            app.save_sync = SaveSync::default();
            app.request_save_automation(Enable::Restore(Some(key.clone())), None, false, cx);
            assert!(app.global_saves.remote_tab_active());
            assert!(app.save_sync.setup.is_some());
            assert!(!app.save_sync.enabled(&key));
            assert!(!root.join("sync.json").exists());
        })
        .unwrap();
        let path = base.join("remote");
        std::fs::create_dir(&path).unwrap();
        win.update(cx, |app, _, cx| {
            app.select_save_remote_directory(vec![path.display().to_string()], cx);
            let selected = Remembered::of(app.save_remote.destination.as_ref().unwrap(), false);
            let change = app.save_sync.setup.as_ref().unwrap().change.clone();
            app.request_save_automation(change, Some(selected), true, cx);
        })
        .unwrap();
        saves::await_save_worker(cx, win, |app| {
            app.save_sync.setup.as_ref().is_some_and(|p| p.busy)
        });
        let persisted = SaveSync::load_from(&root).unwrap();
        assert!(persisted.enabled(&key));
        assert!(!persisted.restore_enabled());
        let last = Remembered::try_load(&root).unwrap().unwrap();
        persisted.check_target(&last).unwrap();
        win.update(cx, |app, _, cx| {
            app.save_sync = persisted;
            app.check_sync_on_startup(cx);
        })
        .unwrap();
        saves::await_save_worker(cx, win, |app| {
            !app.save_sync.verified && app.save_sync.problem.is_none()
        });
        win.update(cx, |app, _, _| assert!(app.save_sync.verified))
            .unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn anonymous_webdav_can_reopen_but_password_only_destinations_cannot() {
        let d = Remembered::Webdav {
            endpoint: "https://example.invalid/dav".into(),
            username: Some("account".into()),
            limited: false,
        };
        assert_eq!(
            d.check_automatic(false, false)
                .unwrap_err()
                .get_ref()
                .unwrap()
                .downcast_ref::<Issue>(),
            Some(&Issue::Webdav)
        );
        assert!(
            Remembered::try_load(Path::new("/nonexistent-maltoria-fixture"))
                .unwrap()
                .is_none()
        );
    }
}
