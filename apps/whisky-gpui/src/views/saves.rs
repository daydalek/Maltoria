use crate::controls::{TypeExt, col, divider_line, icon, muted, pill_badge, row, section_card};
use crate::i18n::s;
use crate::runtime::RuntimeUpdate;
use crate::saves::{self, Action, Failure, GameKey, Report, Status};
use crate::state::{PreviewSheet, WhiskyApp};
use crate::views::cloud_archive::removal::BackupTicket;
use uuid::Uuid;
use crate::theme;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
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
    removal_intent: Option<Uuid>,
    setup_auto: bool,
    recent: std::collections::BTreeSet<std::path::PathBuf>,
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

fn status_banner(status: &Status, busy: bool, text: String) -> Div {
    let (bg, border, fg, icon_name) = if busy {
        (
            theme::accent_subtle_bg(),
            theme::accent_subtle_border(),
            theme::accent_fg(),
            None,
        )
    } else {
        match status {
            Status::Current | Status::Created => (
                theme::installed_bg(),
                theme::card_border(),
                theme::installed_fg(),
                Some("circle-check"),
            ),
            Status::Unconfigured | Status::Changed => (
                theme::accent_subtle_bg(),
                theme::accent_subtle_border(),
                theme::accent_fg(),
                Some("info"),
            ),
            Status::Empty => (
                theme::warning_bg(),
                theme::warning_border(),
                theme::warning_fg(),
                Some("triangle-alert"),
            ),
            Status::Failed(_) => (
                theme::danger_bg(),
                theme::danger_border(),
                theme::danger_fg(),
                Some("triangle-alert"),
            ),
        }
    };
    row()
        .gap(px(theme::SPACE_MD))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_MD))
        .rounded(px(theme::RADIUS_SM))
        .bg(rgba(bg))
        .border_1()
        .border_color(rgba(border))
        .items_center()
        .child(if let Some(name) = icon_name {
            icon(name, theme::ICON_MD)
                .text_color(rgb(fg))
                .into_any_element()
        } else {
            Spinner::new().with_size(px(14.)).into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .typ_leading(theme::TypeRole::BodyMedium)
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .child(text),
        )
}

fn warning_callout(icon_name: &str, text: impl Into<SharedString>) -> Div {
    row()
        .gap(px(theme::SPACE_MD))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_MD))
        .rounded(px(theme::RADIUS_SM))
        .bg(rgba(theme::warning_bg()))
        .border_1()
        .border_color(rgba(theme::warning_border()))
        .items_center()
        .child(icon(icon_name, theme::ICON_SM).text_color(rgb(theme::warning_fg())))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .typ_leading(theme::TypeRole::LabelLarge)
                .text_color(rgb(theme::warning_fg()))
                .child(text.into()),
        )
}

impl WhiskyApp {
    pub(crate) fn load_save_page_by_key(&mut self, key: &GameKey, cx: &mut Context<Self>) -> bool {
        self.save_page = None;
        if self.demo {
            return false;
        }
        let Some(game) = self
            .games()
            .iter()
            .find(|g| g.container == key.container && g.id == key.id)
        else {
            return false;
        };
        self.save_page = Some(SavePage {
            key: key.clone(),
            title: game.title.clone(),
            start: game
                .game_directory()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| game.container.clone()),
            picker: format!("save-folders-{}", uuid::Uuid::new_v4()),
            report: Report::default(),
            busy: false,
            removal_intent: None,
            setup_auto: false,
            recent: Default::default(),
            confirm_empty: false,
            confirmed_empty_ids: Default::default(),
        });
        self.save_action(Action::Inspect, cx);
        true
    }

    pub(crate) fn reconcile_save_page_for_key(
        &mut self,
        key: &GameKey,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.demo {
            return false;
        }
        let Some(title) = self
            .games()
            .iter()
            .find(|g| g.container == key.container && g.id == key.id)
            .map(|g| g.title.clone())
        else {
            self.save_page = None;
            return false;
        };
        if self.save_page.as_ref().is_some_and(|p| &p.key == key) {
            if let Some(page) = &mut self.save_page {
                page.title = title;
            }
            if self.save_page.as_ref().is_some_and(|p| !p.busy) {
                self.save_action(Action::Inspect, cx);
            }
            return true;
        }
        self.load_save_page_by_key(key, cx)
    }

    pub(crate) fn attach_removal_save_page(&mut self, intent: Uuid, key: &GameKey) -> bool {
        let Some(picker) = self.save_page.as_ref().filter(|p| &p.key == key).map(|p| p.picker.clone())
        else {
            return false;
        };
        if !self.bind_cloud_remove_backup_page(intent, key, &picker) {
            return false;
        }
        if let Some(page) = &mut self.save_page {
            page.removal_intent = Some(intent);
        }
        true
    }

    pub(crate) fn abandon_removal_save_page(&mut self) -> Option<Uuid> {
        self.save_page.as_mut().and_then(|page| page.removal_intent.take())
    }

    pub(crate) fn is_removal_save_page(&self, key: &GameKey, picker: &str) -> bool {
        matches!(
            &self.preview.sheet,
            Some(PreviewSheet::Saves(sheet_key)) if sheet_key == key
        ) && self.save_page.as_ref().is_some_and(|p| {
            p.removal_intent.is_some() && &p.key == key && p.picker == picker
        })
    }

    #[cfg(test)]
    pub(super) fn removal_test_page(&self) -> Option<String> {
        let p = self.save_page.as_ref()?;
        p.removal_intent.map(|_| p.picker.clone())
    }

    pub(crate) fn pin_save_folders(
        &mut self,
        purpose: &str,
        paths: Vec<String>,
        single_file: bool,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty()
            && let Some(PreviewSheet::Saves(sheet_key)) = &self.preview.sheet
            && let Some(page) = self
                .save_page
                .as_ref()
                .filter(|p| p.picker == purpose && &p.key == sheet_key)
        {
            let folders: Vec<_> = paths.into_iter().map(Into::into).collect();
            let auto = page.report.settings.folders.is_empty()
                && page.setup_auto
                && page.removal_intent.is_none();
            let action = if single_file {
                Action::PinFiles(folders, auto)
            } else if auto {
                Action::PinSetup(folders, true)
            } else {
                Action::Pin(folders)
            };
            self.save_action(action, cx);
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

    pub(crate) fn refresh_visible_save(&mut self, cx: &mut Context<Self>) {
        if let Some(PreviewSheet::Saves(key)) = self.preview.sheet.clone() {
            if self.save_page.as_ref().is_some_and(|p| p.key == key) {
                self.save_action(Action::Inspect, cx);
            } else {
                let _ = self.reconcile_save_page_for_key(&key, cx);
            }
        } else if self.preview.sheet_history.iter().any(|v| {
            matches!(v, PreviewSheet::Saves(key) if self.save_page.as_ref().is_some_and(|p| &p.key == key))
        }) {
            self.save_action(Action::Inspect, cx);
        }
    }

    fn save_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(page) = &self.save_page else { return };
        if page.busy
            || matches!(
                &self.preview.sheet,
                Some(PreviewSheet::Saves(sheet_key)) if sheet_key != &page.key
            )
        {
            return;
        }
        let key = page.key.clone();
        let mut ticket = None;
        let action = if let Some(intent) = page.removal_intent {
            match action {
                Action::Backup | Action::BackupConfirmedEmpty(_) => {
                    let Some(expected) = page.report.game.clone() else {
                        self.show_notice(s().cloud_remove.backup_unavailable, cx);
                        return;
                    };
                    let picker = page.picker.clone();
                    ticket = self.permit_cloud_remove_backup(intent, &key, &picker, &expected);
                    if ticket.is_none() {
                        self.show_notice(s().cloud_remove.backup_unavailable, cx);
                        return;
                    }
                    Action::BackupBeforeRemoval {
                        expected,
                        approval: match action {
                            Action::BackupConfirmedEmpty(ticket) => Some(ticket),
                            _ => None,
                        },
                    }
                }
                // Use the existing folder choice but don't make an ordinary
                // backup/automation look like the requested explicit version.
                Action::Setup(candidate, _) => Action::PinSuggestion(candidate),
                Action::SetupPair(file, dir, _) => Action::PinSuggestionPair(file, dir),
                Action::Automatic(_) | Action::BackupBeforeRemoval { .. } => return,
                other => other,
            }
        } else {
            action
        };
        if let Some(page) = &mut self.save_page {
            page.confirm_empty = false;
            page.confirmed_empty_ids.clear();
            page.busy = true;
        }
        self.save_job_with_removal(key, action, ticket, cx);
    }

    fn save_job(&mut self, key: GameKey, action: Action, cx: &mut Context<Self>) {
        self.save_job_with_removal(key, action, None, cx)
    }

    fn save_job_with_removal(
        &mut self,
        key: GameKey,
        action: Action,
        ticket: Option<BackupTicket>,
        cx: &mut Context<Self>,
    ) {
        let automatic = matches!(action, Action::Exit);
        let deliver = automatic && self.save_sync.automatic;
        let offline = self.offline();
        let mut delivery_probe = self.bridge.restore_probe();
        let discovery = matches!(action, Action::Discover);
        let manual_write = matches!(
            action,
            Action::Pin(_)
                | Action::PinFiles(..)
                | Action::PinSetup(..)
                | Action::PinMixed(..)
                | Action::Setup(..)
                | Action::PinSuggestion(_)
                | Action::SetupPair(..)
                | Action::PinSuggestionPair(..)
                | Action::Backup
                | Action::BackupConfirmedEmpty(_)
                | Action::BackupBeforeRemoval { .. }
                | Action::Unpin(_)
        );
        // The picker token identifies the actual SavePage instance. Navigating
        // to a nested sheet does not replace it; reopening the game does.
        let page_id = self.save_page.as_ref().map(|p| p.picker.clone());
        let generation = self.preview_sheet_generation;
        let repo = key.repository();
        let context = self.bridge.save_context(&key.container, &key.id);
        let container = std::path::PathBuf::from(&key.container);
        let mut probe = self.bridge.restore_probe();
        let job = cx.background_executor().spawn(async move {
            let response = smol::future::race(async { context.recv().await.ok() }, async {
                smol::Timer::after(std::time::Duration::from_secs(15)).await;
                None
            })
            .await;
            let Some(ctx) = response else {
                // A helper disconnect or failed lookup is not an unsupported game.
                // Never guess a writable identity; exit reports are shown as notices.
                return Report {
                    state: Status::Failed(Failure::Io(s().saves.context_unavailable.to_owned())),
                    ..Default::default()
                };
            };
            smol::unblock(move || {
                if automatic && let Ok(ref path) = repo {
                    return smol::block_on(saves::retry_contended_exit(
                        || {
                            if deliver && let Some(ctx) = &ctx {
                                return super::save_remote::deliver_exit(ctx, offline, &mut delivery_probe);
                            }
                            saves::execute_for_game(Ok(path.clone()), Action::Exit, ctx.as_ref())
                        },
                        || probe(&container),
                        async |delay| {
                            smol::Timer::after(delay).await;
                        },
                        std::time::Duration::from_secs(30 * 60),
                    ));
                }
                saves::execute_for_game(repo, action, ctx.as_ref())
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let mut report = job.await;
            let _ = this.update(cx, |this, cx| {
                let receipt = report.removal_backup.take();
                if automatic && matches!(report.state, Status::Unconfigured) {
                    return;
                }
                if let Some(stats) = &report.delivery {
                    this.show_notice(super::save_remote::delivery_notice(stats), cx);
                }
                if automatic
                    && matches!(
                        report.state,
                        Status::Failed(_) | Status::Empty | Status::Changed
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
                if deliver {
                    this.refresh_visible_save(cx);
                } else if let Some(page) = &mut this.save_page
                    && page.key == key
                    && page_id.as_ref() == Some(&page.picker)
                    && (!automatic || !page.busy)
                {
                    // A new observation invalidates any confirmation attached to
                    // the previous report (including an automatic exit backup).
                    page.confirm_empty = false;
                    page.confirmed_empty_ids.clear();
                    if discovery {
                        page.recent.clear();
                        if let (Some(before), Some(after)) =
                            (&page.report.suggestions, &report.suggestions)
                        {
                            page.recent.extend(
                                after
                                    .iter()
                                    .filter(|item| !before.contains(item))
                                    .map(|item| item.path.clone()),
                            );
                        }
                    }
                    page.report = report;
                    page.busy = false;
                    cx.notify();
                }
                if let (Some(ticket), Some(picker)) = (ticket, page_id.as_deref()) {
                    let receipt = (this.preview_sheet_generation == generation)
                        .then_some(receipt).flatten();
                    this.complete_cloud_remove_backup(ticket, &key, picker, receipt, cx);
                }
                if (automatic || manual_write)
                    && this.preview.sheet == Some(PreviewSheet::GlobalSaves)
                {
                    this.refresh_global_saves(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn save_folder_shortcut(&self, page: &SavePage, index: usize, label: String, path: String, cx: &Context<Self>) -> Button {
        let picker = page.picker.clone();
        let single_file = page.report.file_paths.contains(std::path::Path::new(&path));
        Button::new(("save-location-preset", index))
            .small()
            .icon(icon("folder", theme::ICON_SM))
            .label(label)
            .disabled(page.busy || !self.service_available(if single_file { "system.choosePath" } else { "system.chooseFolders" })
                || !self.service_available("library.saveContext"))
            .on_click(cx.listener(move |this, _, _, _| {
                if this.save_page.as_ref().is_some_and(|p| p.picker == picker && !p.busy) {
                    if single_file {
                        this.bridge.choose_path(&picker, "file", std::path::Path::new(&path).parent().and_then(|p| p.to_str()), None, &[]);
                    } else {
                        this.bridge.choose_folders(&picker, &path);
                    }
                }
            }))
    }

    pub(super) fn save_sheet(&self, cx: &Context<Self>) -> AnyElement {
        let c = &s().common;
        let t = &s().saves;
        let Some(page) = self.save_page.as_ref().filter(|p| {
            self.preview.sheet.as_ref() == Some(&PreviewSheet::Saves(p.key.clone()))
        }) else {
            return col()
                .size_full()
                .items_center()
                .justify_center()
                .p(px(theme::SPACE_3XL))
                .child(muted(c.unavailable))
                .into_any_element();
        };
        let hub = &s().save_center;
        let removal = page.removal_intent.is_some();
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
        let status = if busy {
            c.processing.to_owned()
        } else {
            status_text(&report.state)
        };

        let mut folders = col().gap(px(theme::SPACE_SM));
        for (i, path) in settings.folders.iter().enumerate() {
            let folder = path.clone();
            let single_file = report.file_paths.contains(path);
            let open = path.display().to_string();
            let container = page.key.container.clone();
            folders = folders.child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::card_bg_subtle()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .items_center()
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::accent_subtle_bg()))
                            .border_1()
                            .border_color(rgba(theme::accent_subtle_border()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(if single_file { "file" } else { "folder" }, theme::ICON_MD).text_color(rgb(theme::accent_fg())),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("monospace")
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::text()))
                            .truncate()
                            .child(open.clone()),
                    )
                    .child(
                        Button::new(("save-open", i))
                            .small()
                            .label(t.open)
                            .on_click(cx.listener(move |this, _, _, _| {
                                if single_file { this.bridge.reveal(&container, &open) } else { this.bridge.open(&container, &open) }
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

        let setup = settings.folders.is_empty();
        let mut presets = col().gap(px(theme::SPACE_SM));
        let learned = report.learned.iter().chain(self.cloud_folder_presets(&page.key))
            .filter(|path| !settings.folders.contains(path)).collect::<std::collections::BTreeSet<_>>();
        if !report.shortcuts.is_empty() || !learned.is_empty() {
            presets = presets.child(muted(hub.presets_hint));
            let mut shortcuts = row().flex_wrap().gap(px(theme::SPACE_SM));
            for (index, shortcut) in report.shortcuts.iter().enumerate() {
                let label = match shortcut.root {
                    "game" => s().dialogs.game_folder.to_owned(),
                    "documents" => hub.container_documents.to_owned(),
                    _ => shortcut.suffix().to_owned(),
                };
                let label = if shortcut.profile.is_empty() { label }
                    else { format!("{} · {label}", shortcut.profile) };
                shortcuts = shortcuts.child(self.save_folder_shortcut(page, index, label,
                    shortcut.path.display().to_string(), cx));
            }
            presets = presets.child(shortcuts);
            for (index, path) in learned.into_iter().enumerate() {
                let path = path.display().to_string();
                presets = presets.child(self.save_folder_shortcut(page, report.shortcuts.len() + index,
                    path.clone(), path, cx));
            }
        }
        let expected_backup_page = page.picker.clone();
        let actions = row()
            .gap(px(theme::SPACE_SM))
            .flex_wrap()
            .items_center()
            .when(setup, |r| {
                r.child(
                    Button::new("save-discover")
                        .primary()
                        .icon(icon("search", theme::ICON_SM))
                        .label(hub.discover)
                        .disabled(busy || !known_backend)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.save_action(Action::Discover, cx)),
                        ),
                )
            })
            .child(
                Button::new("save-pin")
                    .icon(icon("folder", theme::ICON_SM))
                    .label(t.pin)
                    .disabled(
                        busy || !known_backend || !self.service_available("system.chooseFolders"),
                    )
                    .on_click(cx.listener(|this, _, _, _| {
                        if let Some(page) = &this.save_page {
                            this.bridge.choose_folders(&page.picker, &page.start);
                        }
                    })),
            )
            .child(
                Button::new("save-pin-file")
                    .icon(icon("file", theme::ICON_SM))
                    .label(t.pin_file)
                    .disabled(busy || !known_backend || !self.service_available("system.choosePath"))
                    .on_click(cx.listener(|this, _, _, _| {
                        if let Some(page) = &this.save_page {
                            this.bridge.choose_path(&page.picker, "file", Some(&page.start), None, &[]);
                        }
                    })),
            )
            .when(!setup, |r| {
                r.child(
                    Button::new("save-check")
                        .icon(icon("refresh-cw", theme::ICON_SM))
                        .label(c.refresh)
                        .disabled(busy)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.save_action(Action::Inspect, cx)),
                        ),
                )
            })
            .child(div().flex_1())
            .when(!setup, |r| {
                r.child(
                    Button::new("save-backup")
                        .primary()
                        .icon(icon("shield-check", theme::ICON_SM))
                        .label(if empty_history && page.confirm_empty {
                            s().save_identity.confirm_empty
                        } else if removal {
                            s().cloud_remove.backup_now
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
                            if !matches!(this.preview.sheet, Some(PreviewSheet::Saves(_)))
                                || !this.save_page.as_ref().is_some_and(|p| p.picker == expected_backup_page)
                            {
                                return;
                            }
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
                )
            });

        let auto_row = row()
            .gap(px(theme::SPACE_MD))
            .pt(px(theme::SPACE_XS))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(theme::text()))
                    .child(t.automatic),
            )
            .child(
                Switch::new("save-automatic")
                    .checked(if setup {
                        page.setup_auto
                    } else {
                        settings.automatic
                    })
                    .disabled(busy || !known_backend)
                    .on_change(cx.listener(move |this, value, _, cx| {
                        if setup {
                            if let Some(p) = &mut this.save_page {
                                p.setup_auto = *value;
                            }
                            cx.notify();
                        } else {
                            this.save_action(Action::Automatic(*value), cx)
                        }
                    })),
            );

        let mut overview_body = col()
            .gap(px(theme::SPACE_LG))
            .when(removal, |d| {
                d.child(warning_callout("info", s().cloud_remove.backup_banner))
            })
            .child(status_banner(&report.state, busy, status))
            .when(!settings.folders.is_empty(), |d| d.child(folders))
            .child(actions)
            .child(presets)
            .when(setup, |d| d.child(muted(hub.scan_hint)))
            .when(!removal, |d| d.child(divider_line()).child(auto_row))
            .when(active, |d| {
                d.child(warning_callout("triangle-alert", t.running))
            })
            .when(!known_backend, |d| {
                d.child(warning_callout(
                    "circle-alert",
                    s().save_identity.helper_needed,
                ))
            });

        if setup && let Some(candidates) = &report.suggestions {
            if candidates.is_empty() {
                overview_body = overview_body.child(muted(hub.no_match));
            }
            for (n, (file_index, dir_index)) in crate::saves::bgi_pairs(candidates).into_iter().enumerate() {
                let file = candidates[file_index].clone();
                let dir = candidates[dir_index].clone();
                overview_body = overview_body.child(
                    col()
                        .gap(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .p(px(theme::SPACE_LG))
                        .bg(rgba(theme::card_bg_subtle()))
                        .child(s().saves.bgi_pair)
                        .child(file.path.display().to_string())
                        .child(dir.path.display().to_string())
                        .child(
                            Button::new(("use-bgi-pair", n))
                                .small()
                                .label(if removal {
                                    s().cloud_remove.use_folder_pair
                                } else {
                                    hub.confirm_backup_pair
                                })
                                .disabled(busy || active || !known_backend)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(p) = &this.save_page
                                        && !this.runtime.entry(&p.key.id).is_some_and(|e| e.state.is_active())
                                    {
                                        this.save_action(Action::SetupPair(file.clone(), dir.clone(), p.setup_auto), cx);
                                    }
                                })),
                        ),
                );
            }
            for (n, item) in candidates.iter().enumerate() {
                let changed = page.recent.contains(&item.path);
                let example = format!(
                    "{} · {} · {} · {}",
                    item.example,
                    item.files,
                    crate::translation::format_bytes_human(item.bytes),
                    chrono::DateTime::from_timestamp_millis(item.newest_ms)
                        .map(|d| d
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string())
                        .unwrap_or_default()
                );
                let candidate = item.clone();
                overview_body = overview_body.child(
                    col()
                        .gap(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .p(px(theme::SPACE_LG))
                        .bg(rgba(theme::card_bg_subtle()))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::text()))
                                .child(item.path.display().to_string()),
                        )
                        .child(muted(example))
                        .child(
                            row()
                                .items_center()
                                .flex_wrap()
                                .gap(px(theme::SPACE_SM))
                                .when(changed, |r| {
                                    r.child(pill_badge(
                                        hub.changed,
                                        theme::installed_bg(),
                                        theme::installed_fg(),
                                        None,
                                    ))
                                })
                                .child(div().flex_1())
                                .child(
                                    Button::new(("use-suggestion", n))
                                        .small()
                                        .label(if removal { s().cloud_remove.use_folder } else { hub.confirm_backup })
                                        .disabled(busy || active || !known_backend)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(p) = &this.save_page
                                                && !this
                                                    .runtime
                                                    .entry(&p.key.id)
                                                    .is_some_and(|e| e.state.is_active())
                                            {
                                                this.save_action(
                                                    Action::Setup(candidate.clone(), p.setup_auto),
                                                    cx,
                                                )
                                            }
                                        })),
                                ),
                        ),
                );
            }
        }
        if page.confirm_empty && empty_history {
            let mut review = col()
                .gap(px(theme::SPACE_SM))
                .p(px(theme::SPACE_LG))
                .rounded(px(theme::RADIUS_SM))
                .bg(rgba(theme::warning_bg()))
                .border_1()
                .border_color(rgba(theme::warning_border()))
                .child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .items_center()
                        .child(
                            icon("triangle-alert", theme::ICON_SM)
                                .text_color(rgb(theme::warning_fg())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ_leading(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::warning_fg()))
                                .child(s().save_identity.empty_hint),
                        ),
                );
            if let Some(ticket) = &report.empty_review {
                for (i, src) in ticket.sources().iter().enumerate() {
                    let id = src.location.id.clone();
                    let checked = page.confirmed_empty_ids.contains(&id);
                    review = review.child(
                        row()
                            .id(("confirm-empty-location", i))
                            .w_full()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_SM))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if checked {
                                theme::accent_subtle_bg()
                            } else {
                                theme::card_bg()
                            }))
                            .border_1()
                            .border_color(rgba(if checked {
                                theme::accent_subtle_border()
                            } else {
                                theme::card_border()
                            }))
                            .items_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgba(theme::hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(page) = &mut this.save_page
                                    && page.confirm_empty
                                    && !page.confirmed_empty_ids.remove(&id)
                                {
                                    page.confirmed_empty_ids.insert(id.clone());
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .rounded(px(theme::RADIUS_XS))
                                    .border_1()
                                    .border_color(rgba(if checked {
                                        theme::accent_subtle_border()
                                    } else {
                                        theme::surface_border()
                                    }))
                                    .bg(rgba(if checked {
                                        theme::accent_subtle_hover()
                                    } else {
                                        theme::card_bg_subtle()
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |b| {
                                        b.child(
                                            icon("check", theme::ICON_XS)
                                                .text_color(rgb(theme::accent_fg())),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("monospace")
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(theme::text()))
                                    .truncate()
                                    .child(src.physical.display().to_string()),
                            ),
                    );
                }
            }
            review = review.child(
                row().justify_end().child(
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
            );
            overview_body = overview_body.child(review);
        }

        let mut history = col().gap(px(theme::SPACE_SM));
        if report.history.is_empty() {
            history = history.child(
                col()
                    .w_full()
                    .py(px(theme::SPACE_2XL))
                    .px(px(theme::SPACE_XL))
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::card_bg_subtle()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .child(icon("clock-3", theme::ICON_LG).text_color(rgb(theme::muted_color())))
                    .child(muted(t.no_history).typ(theme::TypeRole::BodyMedium)),
            );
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
            let (kind, badge_bg, badge_fg, badge_border) = if !snapshot.readable {
                (
                    c.unavailable,
                    theme::danger_bg(),
                    theme::danger_fg(),
                    Some(theme::danger_border()),
                )
            } else if snapshot.safety {
                (
                    s().save_packs.safety_copy,
                    theme::installed_bg(),
                    theme::installed_fg(),
                    None,
                )
            } else if snapshot.automatic {
                (c.auto, theme::badge_bg(), theme::badge_text(), None)
            } else {
                (
                    s().bottle.manual,
                    theme::accent_subtle_bg(),
                    theme::accent_fg(),
                    Some(theme::accent_subtle_border()),
                )
            };
            history = history.child(
                row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::card_bg_subtle()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if snapshot.readable {
                                theme::badge_bg()
                            } else {
                                theme::danger_bg()
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(
                                    if snapshot.readable {
                                        "clock-3"
                                    } else {
                                        "triangle-alert"
                                    },
                                    theme::ICON_SM,
                                )
                                .text_color(rgb(
                                    if snapshot.readable {
                                        theme::subtext()
                                    } else {
                                        theme::danger_fg()
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::text()))
                            .truncate()
                            .child(date),
                    )
                    .child(pill_badge(kind, badge_bg, badge_fg, badge_border))
                    .when(snapshot.readable, |r| {
                        r.child(
                            muted(crate::translation::format_bytes_human(snapshot.bytes))
                                .font_family("monospace")
                                .typ(theme::TypeRole::LabelLarge),
                        )
                    })
                    .when_some(snapshot.id.clone(), |r, id| {
                        let copy = id.clone();
                        r.child(
                            Button::new(("snapshot-copy", i))
                                .small()
                                .ghost()
                                .label(hub.copy)
                                .disabled(busy || self.global_saves.is_busy())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_version_action(copy.clone(), false, cx)
                                })),
                        )
                        .child(
                            Button::new(("snapshot-restore", i))
                                .small()
                                .label(hub.restore)
                                .disabled(
                                    busy || active
                                        || self.global_saves.is_busy()
                                        || self.save_restore.busy(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_version_action(id.clone(), true, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("snapshot-open", i))
                            .ghost()
                            .small()
                            .label(t.open)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !materialize {
                                    this.bridge.open(&container, &path.to_string_lossy());
                                    return;
                                }
                                let path = path.clone();
                                let container = container.clone();
                                let job = smol::unblock(move || saves::open_snapshot(&path));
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

        let content = col()
            .w_full()
            .p(px(theme::SPACE_3XL))
            .gap(px(theme::SPACE_2XL))
            .child(
                section_card(
                    page.title.clone(),
                    report.game.as_ref().map(|g| match &g.account {
                        Some(account) => {
                            s().save_identity.account_scope(account, &g.backend).into()
                        }
                        None => g.backend.clone().into(),
                    }),
                    overview_body,
                )
                .flex_shrink_0(),
            )
            .when(!removal && (!setup || !report.history.is_empty()), |d| {
                d.child(
                    section_card(t.history, Some(t.history_hint.into()), history).flex_shrink_0(),
                )
            });

        col()
            .size_full()
            .min_h_0()
            .child(self.flex_scroll("saves-scroll", content, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod flow_tests {
    use super::{Action, Failure, GameKey, Report, SavePage, Status, WhiskyApp, s};
    #[gpui_kit::test]
    fn lost_context_reports_failure_and_releases_original_page_behind_nested_sheet(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let view = cx.add_window(|w, cx| {
            WhiskyApp::new_with_bridge(
                w,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let key = GameKey {
            container: "/synthetic-unopened".into(),
            id: "fixture".into(),
        };
        view.update(cx, |app, _, cx| {
            app.save_page = Some(SavePage {
                key: key.clone(),
                title: "fixture".into(),
                start: String::new(),
                picker: "fixture-page".into(),
                report: Report::default(),
                busy: false,
            removal_intent: None,
                setup_auto: false,
                recent: Default::default(),
                confirm_empty: false,
                confirmed_empty_ids: Default::default(),
            });
            app.save_action(Action::Inspect, cx);
            app.preview_sheet_generation = app.preview_sheet_generation.wrapping_add(1);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, view, |app| app.save_page.as_ref().unwrap().busy);
        view.update(cx, |app, _, cx| {
            assert!(matches!(
                app.save_page.as_ref().unwrap().report.state,
                Status::Failed(Failure::Io(_))
            ));
            app.save_job(key, Action::Exit, cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, view, |app| app.notice.is_none());
        view.update(cx, |app, _, _| {
            assert!(
                app.notice
                    .as_ref()
                    .unwrap()
                    .contains(s().saves.context_unavailable)
            )
        })
        .unwrap();
    }
}
