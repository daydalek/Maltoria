use crate::controls::{col, muted, row, section_card};
use crate::i18n::s;
use crate::runtime::RuntimeUpdate;
use crate::saves::{self, Action, Failure, GameKey, Report, Status};
use crate::state::{PreviewSheet, WhiskyApp};
use crate::theme;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    switch::Switch,
};
use gpui_kit::{prelude::*, *};

pub(crate) struct SavePage {
    key: GameKey,
    title: String,
    start: String,
    picker: String,
    report: Report,
    busy: bool,
    confirm_empty: bool,
    confirmed_empty_ids: std::collections::BTreeSet<String>,
}

impl SavePage {
    fn reviewed_empty(&self) -> Option<maltoria_saves::EmptyConfirmation> {
        let ticket = self.report.empty_review.as_ref()?;
        (self.confirm_empty
            && !ticket.sources().is_empty()
            && ticket
                .sources()
                .iter()
                .all(|src| self.confirmed_empty_ids.contains(&src.location.id)))
        .then(|| ticket.clone())
    }
}

fn status_text(status: &Status) -> String {
    let t = &s().saves;
    match status {
        Status::Unconfigured => t.pin_hint,
        Status::Empty => t.empty,
        Status::Changed => t.changed,
        Status::Current => t.current,
        Status::Created => t.created,
        Status::Failed(Failure::RepositoryBusy) => s().bridge.bottle_busy_notice,
        Status::Failed(Failure::Unsafe) => t.unsafe_path,
        Status::Failed(Failure::TooLarge) => t.too_large,
        Status::Failed(Failure::Unstable) => t.unstable,
        Status::Failed(Failure::Io(reason)) => return t.io_error(reason),
    }
    .to_owned()
}

impl WhiskyApp {
    pub(crate) fn load_save_page(&mut self, index: usize, cx: &mut Context<Self>) {
        self.save_page = None;
        let Some(game) = self.game(index).filter(|_| !self.demo) else {
            return;
        };
        self.save_page = Some(SavePage {
            key: GameKey {
                container: game.container.clone(),
                id: game.id.clone(),
            },
            title: game.title.clone(),
            start: game
                .game_directory()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| game.container.clone()),
            picker: format!("save-folders-{}", uuid::Uuid::new_v4()),
            report: Report::default(),
            busy: false,
            confirm_empty: false,
            confirmed_empty_ids: Default::default(),
        });
        self.save_action(Action::Inspect, cx);
    }

    pub(crate) fn pin_save_folders(
        &mut self,
        purpose: &str,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty()
            && matches!(self.preview.sheet, Some(PreviewSheet::Saves(_)))
            && self.save_page.as_ref().is_some_and(|p| p.picker == purpose)
        {
            self.save_action(Action::Pin(paths.into_iter().map(Into::into).collect()), cx);
        }
    }

    pub(crate) fn observe_save_sessions(&mut self, update: &RuntimeUpdate, cx: &mut Context<Self>) {
        let ended = self.save_sessions.observe(update, |id| {
            let mut matches = self
                .bottle_entries
                .values()
                .flatten()
                .filter(|g| g.id == id);
            let game = matches.next()?;
            // Ambiguous pinned paths cannot safely identify the owning bottle.
            matches.next().is_none().then(|| game.container.clone())
        });
        for key in ended {
            self.save_job(key, Action::Exit, cx);
        }
    }

    fn save_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(page) = &mut self.save_page else {
            return;
        };
        if page.busy {
            return;
        }
        page.confirm_empty = false;
        page.confirmed_empty_ids.clear();
        page.busy = true;
        let key = page.key.clone();
        self.save_job(key, action, cx);
    }

    fn save_job(&mut self, key: GameKey, action: Action, cx: &mut Context<Self>) {
        let automatic = matches!(action, Action::Exit);
        let generation = self.preview_sheet_generation;
        let repo = key.repository();
        let context = self.bridge.save_context(&key.container, &key.id);
        let container = std::path::PathBuf::from(&key.container);
        let mut probe = self.bridge.restore_probe();
        let job = cx.background_executor().spawn(async move {
            let ctx = context.recv().await.ok();
            if automatic && let Ok(ref path) = repo {
                return saves::retry_contended_exit(
                    || saves::execute_for_game(Ok(path.clone()), Action::Exit, ctx.as_ref()),
                    || probe(&container),
                    async |delay| {
                        smol::Timer::after(delay).await;
                    },
                    std::time::Duration::from_secs(30 * 60),
                )
                .await;
            }
            saves::execute_for_game(repo, action, ctx.as_ref())
        });
        cx.spawn(async move |this, cx| {
            let report = job.await;
            let _ = this.update(cx, |this, cx| {
                if automatic && matches!(report.state, Status::Unconfigured) {
                    return;
                }
                if automatic
                    && matches!(
                        report.state,
                        Status::Failed(_) | Status::Created | Status::Empty | Status::Changed
                    )
                {
                    let title = this
                        .bottle_entries
                        .get(&key.container)
                        .and_then(|games| games.iter().find(|g| g.id == key.id))
                        .map(|g| g.title.as_str())
                        .unwrap_or(&key.id);
                    this.show_notice(format!("{} · {}", title, status_text(&report.state)), cx);
                }
                if let Some(page) = &mut this.save_page
                    && page.key == key
                    && this.preview_sheet_generation == generation
                    && (!automatic || !page.busy)
                {
                    // A new observation invalidates any confirmation attached to
                    // the previous report (including an automatic exit backup).
                    page.confirm_empty = false;
                    page.confirmed_empty_ids.clear();
                    page.report = report;
                    page.busy = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_sheet(&self, cx: &Context<Self>) -> AnyElement {
        let c = &s().common;
        let t = &s().saves;
        let Some(page) = &self.save_page else {
            return muted(c.unavailable).into_any_element();
        };
        let report = &page.report;
        let settings = &report.settings;
        let busy = page.busy;
        let active = self
            .runtime
            .entry(&page.key.id)
            .is_some_and(|e| e.state.is_active());
        let known_backend = self.service_available("library.saveContext");
        let confirmed_all = page.reviewed_empty().is_some();
        let empty_history = report.empty_review.is_some() && matches!(report.state, Status::Empty);
        let error = matches!(report.state, Status::Failed(_));
        let status = if busy {
            c.processing.to_owned()
        } else {
            status_text(&report.state)
        };
        let mut folders = col().gap(px(theme::SPACE_MD));
        for (i, path) in settings.folders.iter().enumerate() {
            let folder = path.clone();
            let open = path.display().to_string();
            let container = page.key.container.clone();
            folders = folders.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .child(div().flex_1().min_w_0().child(open.clone()))
                    .child(
                        Button::new(("save-open", i))
                            .small()
                            .label(t.open)
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.bridge.open(&container, &open)
                            })),
                    )
                    .child(
                        Button::new(("save-unpin", i))
                            .small()
                            .ghost()
                            .disabled(busy || !known_backend)
                            .label(t.unpin)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_action(Action::Unpin(folder.clone()), cx)
                            })),
                    ),
            );
        }
        folders = folders
            .child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .flex_wrap()
                    .child(
                        Button::new("save-pin")
                            .label(t.pin)
                            .disabled(
                                busy || !known_backend
                                    || !self.service_available("system.chooseFolders"),
                            )
                            .on_click(cx.listener(|this, _, _, _| {
                                if let Some(page) = &this.save_page {
                                    this.bridge.choose_folders(&page.picker, &page.start);
                                }
                            })),
                    )
                    .child(
                        Button::new("save-check")
                            .label(c.refresh)
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.save_action(Action::Inspect, cx)),
                            ),
                    )
                    .child(
                        Button::new("save-backup")
                            .primary()
                            .label(if empty_history && page.confirm_empty {
                                s().save_identity.confirm_empty
                            } else {
                                t.backup
                            })
                            .disabled(
                                busy || !known_backend
                                    || active
                                    || settings.folders.is_empty()
                                    || (empty_history && page.confirm_empty && !confirmed_all),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if empty_history && let Some(page) = &mut this.save_page {
                                    if !page.confirm_empty {
                                        page.confirm_empty = true;
                                        cx.notify();
                                        return;
                                    }
                                    if let Some(ticket) = page.reviewed_empty() {
                                        this.save_action(Action::BackupConfirmedEmpty(ticket), cx);
                                    }
                                } else {
                                    this.save_action(Action::Backup, cx);
                                }
                            })),
                    ),
            )
            .child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .items_center()
                    .child(div().flex_1().child(t.automatic))
                    .child(
                        Switch::new("save-automatic")
                            .checked(settings.automatic)
                            .disabled(busy || !known_backend || settings.folders.is_empty())
                            .on_change(cx.listener(|this, value, _, cx| {
                                this.save_action(Action::Automatic(*value), cx)
                            })),
                    ),
            )
            .when(active, |d| d.child(muted(t.running)))
            .when(!known_backend, |d| {
                d.child(muted(s().save_identity.helper_needed))
            })
            .when(page.confirm_empty && empty_history, |d| {
                let mut review = col()
                    .gap(px(theme::SPACE_SM))
                    .child(muted(s().save_identity.empty_hint));
                if let Some(ticket) = &report.empty_review {
                    for (i, src) in ticket.sources().iter().enumerate() {
                        let id = src.location.id.clone();
                        let active = page.confirmed_empty_ids.contains(&id);
                        review = review.child(
                            Button::new(("confirm-empty-location", i))
                                .small()
                                .label(src.physical.display().to_string())
                                .when(active, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(page) = &mut this.save_page
                                        && page.confirm_empty
                                        && !page.confirmed_empty_ids.remove(&id)
                                    {
                                        page.confirmed_empty_ids.insert(id.clone());
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
                d.child(
                    review.child(
                        Button::new("cancel-empty-review")
                            .ghost()
                            .small()
                            .label(c.cancel)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = &mut this.save_page {
                                    page.confirm_empty = false;
                                    page.confirmed_empty_ids.clear();
                                }
                                cx.notify();
                            })),
                    ),
                )
            });

        let mut history = col().gap(px(theme::SPACE_MD));
        if report.history.is_empty() {
            history = history.child(muted(t.no_history));
        }
        for (i, snapshot) in report.history.iter().enumerate() {
            let path = snapshot.directory.clone();
            let materialize = snapshot.materializable;
            let container = page.key.container.clone();
            let date = chrono::DateTime::from_timestamp_millis(snapshot.created_ms)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| c.unknown.to_owned());
            let kind = if !snapshot.readable {
                c.unavailable
            } else if snapshot.automatic {
                c.auto
            } else {
                s().bottle.manual
            };
            history = history.child(
                row()
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .child(div().flex_1().child(date))
                    .child(muted(kind))
                    .when(snapshot.readable, |row| {
                        row.child(muted(crate::translation::format_bytes_human(
                            snapshot.bytes,
                        )))
                    })
                    .child(
                        Button::new(("snapshot-open", i))
                            .small()
                            .label(t.open)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !materialize {
                                    this.bridge.open(&container, &path.to_string_lossy());
                                    return;
                                }
                                let path = path.clone();
                                let container = container.clone();
                                let job = cx
                                    .background_executor()
                                    .spawn(async move { saves::open_snapshot(&path) });
                                cx.spawn(async move |this, cx| {
                                    let result = job.await;
                                    let _ = this.update(cx, |this, cx| match result {
                                        Ok(p) => this.bridge.open(&container, &p.to_string_lossy()),
                                        Err(e) => {
                                            this.show_notice(s().saves.io_error(&e.to_string()), cx)
                                        }
                                    });
                                })
                                .detach()
                            })),
                    ),
            );
        }
        col()
            .id("saves-scroll")
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(theme::SPACE_3XL))
            .gap(px(theme::SPACE_XL))
            .child(
                section_card(
                    page.title.clone(),
                    report.game.as_ref().map(|g| match &g.account {
                        Some(account) => {
                            s().save_identity.account_scope(account, &g.backend).into()
                        }
                        None => g.backend.clone().into(),
                    }),
                    col()
                        .gap(px(theme::SPACE_MD))
                        .child(
                            muted(status)
                                .when(error && !busy, |d| d.text_color(rgb(theme::danger_fg()))),
                        )
                        .child(folders),
                )
                .flex_shrink_0(),
            )
            .child(section_card(t.history, Some(t.history_hint.into()), history).flex_shrink_0())
            .into_any_element()
    }
}
