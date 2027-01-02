//! Task navigation for the existing backup, import and restore workers.
use super::*;
use crate::state::PreviewSheet;

impl Tab {
    pub(super) fn scroll_id(self) -> &'static str {
        match self {
            Self::Library => "global-saves-scroll",
            Self::History => "save-version-list",
            Self::Clean => "save-maintenance",
            Self::Packs => "save-files",
            Self::Restore => "save-restore",
            Self::Remote => "save-external",
            _ => "save-choices",
        }
    }
    fn label(self) -> &'static str {
        let h = &s().save_center;
        let t = &s().global_saves;
        match self {
            Self::Library => h.home,
            Self::History => s().saves.history,
            Self::Tools => h.tools,
            Self::Find => h.find,
            Self::Copy => h.copy,
            Self::Transfer => h.transfer,
            Self::Clean => t.clean,
            Self::Packs => t.pack_tab,
            Self::Restore => t.restore_tab,
            Self::Remote => s().save_remote.title,
        }
    }
}
impl GlobalSaves {
    pub(super) fn clear_selection(&mut self) {
        self.checked.clear();
        self.selected_batch = None;
        self.selected_version = None;
        self.note_input = None;
        self.version_page = 0;
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy
    }
    pub(crate) fn restore_pending(&self) -> bool {
        self.data.pending
    }
    pub(crate) fn remembered(&self) -> Option<&crate::views::save_remote::Remembered> {
        self.data.last_destination.as_ref()
    }
    pub(crate) fn set_remembered(&mut self, last: Option<crate::views::save_remote::Remembered>) {
        self.data.last_destination = last;
    }
    /// Select the newest backup of every set, for copying them together.
    fn select_all_latest(&mut self) {
        self.clear_selection();
        self.checked = self
            .data
            .sets
            .iter()
            .filter(|(_, row)| row.latest.is_some())
            .map(|(id, _)| id.clone())
            .collect();
    }
    pub(crate) fn exporting(&self) -> bool {
        self.outgoing
    }

    pub(crate) fn imported_versions(&mut self, ids: Vec<String>) {
        for id in ids {
            if !self.incoming.contains(&id) {
                self.incoming.push(id);
            }
        }
        self.just_imported = !self.outgoing;
    }

    pub(crate) fn finish_imports(&mut self, applied: &std::collections::BTreeSet<String>) {
        self.incoming.retain(|id| !applied.contains(id));
    }

    pub(crate) fn home(&mut self) {
        self.tab = Tab::Library;
        self.outgoing = false;
        self.just_imported = false;
        self.clear_selection();
    }
}

impl WhiskyApp {
    pub(in crate::views) fn navigate_saves(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if tab != Tab::Remote {
            self.leave_remote_panel();
        }
        if tab != Tab::Remote { self.global_saves_focus_entry = None; }
        if tab != Tab::Library {
            self.save_relink.cancel();
        }
        self.preview
            .form_scroll_handle(tab.scroll_id())
            .set_offset(point(px(0.), px(0.)));
        let g = &mut self.global_saves;
        let previous = g.tab;
        if previous == Tab::Library { g.home_page = g.page; }
        g.page = if tab == Tab::Library { g.home_page } else { 0 };
        if tab == Tab::Library {
            g.tab = Tab::Library;
            // The home list keeps checked games, never an implicit single-version export.
            g.selected_version = None;
            g.selected_batch = None;
            g.outgoing = false;
            g.just_imported = false;
        } else {
            g.tab = tab;
            g.just_imported = false;

            if tab == Tab::Copy {
                g.outgoing = true;
                self.save_packs.reset_export();
            } else if !matches!(tab, Tab::Packs | Tab::Remote) {
                g.outgoing = false;
            }
            if !g.outgoing && matches!(tab, Tab::Remote | Tab::Packs) {
                g.just_imported = !g.incoming.is_empty();
            }
            if tab == Tab::History && previous == Tab::Library {
                g.version_page = 0;
                g.selected_version = None;
                g.selected_batch = None;
            }
        }
        if tab == Tab::Restore && !self.save_restore.has_queue() {
            self.restore_load(cx);
        }
        cx.notify()
    }

    /// Carry an explicit snapshot ID across the two sheets. Never recover
    /// the selection from the order of a subsequently refreshed history.
    pub(crate) fn save_version_action(
        &mut self,
        id: String,
        restore: bool,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.global_saves.busy || (restore && self.save_restore.busy()) {
            return;
        }
        if restore && let Some(PreviewSheet::Saves(k))=&self.preview.sheet {
            let key=maltoria_saves::identity::EntryKey{container:k.container.clone(),entry:k.id.clone()};
            self.show_imported_saves_for(vec![id],Some(key),cx);
            return;
        }
        self.global_saves.clear_selection();
        self.global_saves.selected_version = Some(id);
        if !self.global_saves_open() {
            self.open_preview_sheet(PreviewSheet::GlobalSaves, cx);
        }
        self.navigate_saves(if restore { Tab::Restore } else { Tab::Copy }, cx);
        if restore && self.save_restore.has_queue() {
            self.restore_load(cx);
        }
    }

    pub(super) fn route_button(
        &self,
        id: &'static str,
        label: &'static str,
        glyph: &'static str,
        tab: Tab,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .ghost()
            .icon(icon(glyph, theme::ICON_SM))
            .label(label)
            .disabled(self.global_saves.busy || (tab == Tab::Restore && self.save_restore.busy()))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate_saves(tab, cx)))
    }

    pub(super) fn save_center_header(&self, count: usize, unset: usize, cx: &Context<Self>) -> Div {
        let h = &s().save_center;
        let t = &s().global_saves;
        let g = &self.global_saves;
        let home = g.tab == Tab::Library;
        let is_games_group = matches!(g.tab, Tab::Library | Tab::Restore);
        let is_cloud_group = matches!(g.tab, Tab::Remote | Tab::Find | Tab::Copy);
        let is_tools_group = matches!(
            g.tab,
            Tab::Tools | Tab::Packs | Tab::Transfer | Tab::History | Tab::Clean
        );
        let seg_btn = |id: &'static str,
                       label: &'static str,
                       glyph: &'static str,
                       active: bool,
                       target: Tab| {
            Button::new(id)
                .small()
                .when(active, |b| b.primary())
                .when(!active, |b| b.ghost())
                .icon(icon(glyph, theme::ICON_SM))
                .label(label)
                .disabled(g.busy || self.save_restore.busy())
                .on_click(cx.listener(move |this, _, _, cx| this.navigate_saves(target, cx)))
        };
        let top_tabs = row()
            .items_center()
            .gap(px(theme::SPACE_XS))
            .p(px(theme::SPACE_XXS))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgb(theme::surface_container_high()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .child(seg_btn(
                "saves-tab-games",
                h.tab_games,
                "gamepad-2",
                is_games_group,
                Tab::Library,
            ))
            .child(seg_btn(
                "saves-tab-cloud",
                h.tab_cloud,
                "cloud",
                is_cloud_group,
                Tab::Remote,
            ))
            .child(seg_btn(
                "saves-tab-tools",
                h.tab_tools,
                "wrench",
                is_tools_group,
                Tab::Tools,
            ));

        let mut header = col()
            .flex_shrink_0()
            .bg(rgb(theme::surface_container()))
            .border_b_1()
            .border_color(rgba(theme::divider()))
            .px(px(theme::SPACE_3XL))
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_MD))
            .child(
                row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(theme::SPACE_MD))
                    .child(top_tabs)
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(145.))
                            .gap(px(theme::SPACE_XXS))
                            .when(home, |d| {
                                d.child(
                                    muted(h.coverage(&unset.to_string(), &count.to_string()))
                                        .typ(theme::TypeRole::LabelMedium),
                                )
                                .when_some(g.backup_summary(), |d, (text, warn)| {
                                    d.child(
                                        div()
                                            .typ(theme::TypeRole::LabelMedium)
                                            .text_color(rgb(if warn {
                                                theme::warning_fg()
                                            } else {
                                                theme::subtext()
                                            }))
                                            .child(text),
                                    )
                                })
                            })
                            .when(!home, |d| {
                                d.child(
                                    div()
                                        .typ(theme::TypeRole::TitleMedium)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::text()))
                                        .child(if matches!(g.tab, Tab::Packs | Tab::Remote) {
                                            format!(
                                                "{} · {}",
                                                g.tab.label(),
                                                if g.outgoing { h.copy } else { h.find }
                                            )
                                        } else {
                                            g.tab.label().to_owned()
                                        }),
                                )
                            }),
                    )
                    .when(
                        g.plan.is_none() && matches!(g.tab, Tab::Packs | Tab::Remote),
                        |r| {
                            let outgoing = g.outgoing;
                            r.child(
                                Button::new("save-direction")
                                    .small()
                                    .label(if outgoing { h.find } else { h.copy })
                                    .disabled(
                                        g.busy
                                            || self.save_restore.busy()
                                            || self.save_remote_in_flight.is_some(),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.leave_remote_panel();
                                        this.save_packs.reset_export();
                                        if outgoing {
                                            this.global_saves.outgoing = false;
                                            this.global_saves.just_imported =
                                                !this.global_saves.incoming.is_empty();
                                            cx.notify();
                                        } else {
                                            let tab = if this
                                                .global_saves
                                                .selected_snapshots()
                                                .is_empty()
                                            {
                                                Tab::History
                                            } else {
                                                Tab::Copy
                                            };
                                            this.navigate_saves(tab, cx);
                                        }
                                    })),
                            )
                        },
                    )
                    .when(g.data.damaged > 0, |r| {
                        r.child(pill_badge(
                            t.legacy_damaged(g.data.damaged),
                            theme::warning_bg(),
                            theme::warning_fg(),
                            Some(theme::warning_border()),
                        ))
                    })
                    .when(!home, |r| r.child(muted(t.free_space(&bytes(g.data.free)))))
                    .when(home && g.checked.is_empty(), |r| {
                        r.child(
                            Button::new("global-all")
                                .primary()
                                .icon(icon("shield-check", theme::ICON_SM))
                                .label(t.backup_all)
                                .disabled(g.busy || count == 0)
                                .on_click(cx.listener(|this, _, _, cx| this.backup_configured(cx))),
                        )
                    }),
            );
        if home {
            header = header.child(
                row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(theme::SPACE_MD))
                    .child(self.sync_controls(None, cx)),
            );
        }
        header
    }

    pub(super) fn setup_button(&self, index: usize, cx: &Context<Self>) -> Button {
        let game = &self.games()[index];
        let key = crate::saves::GameKey {
            container: game.container.clone(),
            id: game.id.clone(),
        };
        Button::new(("save-setup", index))
            .small()
            .label(s().save_center.setup)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_preview_sheet(PreviewSheet::Saves(key.clone()), cx);
            }))
    }

    pub(super) fn save_cover(&self, index: Option<usize>, cx: &Context<Self>) -> Div {
        let cover = div()
            .w(px(36.))
            .h(px(46.))
            .rounded(px(theme::RADIUS_SM))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .bg(rgba(theme::accent_subtle_bg()));
        if let Some(path) = index.and_then(|i| self.artwork(i)) {
            cover.child(
                self.cover_image(path, cx)
                    .w(px(36.))
                    .h(px(46.))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(crate::views::cover_placeholder(theme::ICON_MD)),
            )
        } else {
            cover.child(
                icon(
                    if index.is_some() {
                        "gamepad-2"
                    } else {
                        "archive"
                    },
                    theme::ICON_LG,
                )
                .text_color(rgb(theme::accent_fg())),
            )
        }
    }

    pub(super) fn profile_actions(
        &self,
        n: usize,
        key: &str,
        v: &SetRow,
        installed: Option<usize>,
        cx: &Context<Self>,
    ) -> Div {
        let id = key.to_owned();
        let backup = id.clone();
        let relink = id.clone();
        let active = self.global_saves.busy || self.save_restore.busy();
        let copy = v.latest.clone();
        row()
            .items_center()
            .gap(px(theme::SPACE_XS))
            .flex_wrap()
            .when_some(installed, |r, index| {
                r.child(
                    self.setup_button(index, cx)
                        .ghost()
                        .label("")
                        .icon(icon("settings", theme::ICON_SM))
                        .tooltip(s().save_center.setup),
                )
            })
            .child(
                Button::new(("profile-history", n))
                    .ghost()
                    .small()
                    .label(s().saves.history)
                    .disabled(active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.global_saves.clear_selection();
                        this.global_saves.checked.insert(id.clone());
                        this.navigate_saves(Tab::History, cx);
                    })),
            )
            // Linked games can still be relinked by selecting their row.
            .when(v.container.is_none(), |r| {
                r.child(
                    Button::new(("profile-relink", n))
                        .ghost()
                        .small()
                        .label(s().save_identity.relink)
                        .disabled(active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.link_imported_save(relink.clone(), cx);
                        })),
                )
            })
            .when(v.target.sources.is_err(), |r| {
                r.child(
                    Button::new(("profile-copy", n))
                        .small()
                        .icon(icon("package", theme::ICON_SM))
                        .label(s().save_center.copy)
                        .disabled(active || copy.is_none())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(id) = &copy {
                                this.save_version_action(id.clone(), false, cx);
                            }
                        })),
                )
            })
            .when(v.target.sources.is_ok(), |r| {
                r.child(
                    Button::new(("profile-backup", n))
                        .small()
                        .icon(icon("shield-check", theme::ICON_SM))
                        .label(s().saves.backup)
                        .disabled(active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.collect_saves([backup.clone()].into(), None, true, cx);
                        })),
                )
            })
    }

    pub(super) fn version_actions(&self, cx: &Context<Self>) -> Div {
        let h = &s().save_center;
        let g = &self.global_saves;
        row()
            .items_center()
            .flex_wrap()
            .gap(px(theme::SPACE_SM))
            .when_some(g.selected_batch.as_ref(), |r, b| {
                r.child(muted(format!("{} · {}", h.batch, date(b.created_ms))))
            })
            .child(div().flex_1())
            .child(self.route_button("version-copy", h.copy, "package", Tab::Copy, cx))
            .child(
                Button::new("version-restore")
                    .small()
                    .primary()
                    .label(h.restore)
                    .disabled(
                        g.busy || g.selected_snapshots().is_empty() || self.save_restore.busy(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.navigate_saves(Tab::Restore, cx);
                        if this.save_restore.has_queue() {
                            this.restore_load(cx)
                        }
                    })),
            )
    }

    pub(crate) fn link_imported_save(&mut self, set: String, cx: &mut Context<Self>) {
        self.navigate_saves(Tab::Library, cx);
        self.global_saves.clear_selection();
        self.global_saves.checked.insert(set.clone());
        self.load_relink(set, cx);
    }

    pub(in crate::views) fn focused_restore_target(&self) -> Option<maltoria_saves::identity::EntryKey> {
        let preferred=match &self.preview.sheet{
            Some(PreviewSheet::Saves(k))=>Some(maltoria_saves::identity::EntryKey{container:k.container.clone(),entry:k.id.clone()}),
            _=>None,
        };
        preferred.or_else(|| self.global_saves_focus_entry.as_ref().map(|(container, entry)|
            maltoria_saves::identity::EntryKey {container: container.clone(), entry: entry.clone()}))
    }
    pub(crate) fn show_imported_saves(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.show_imported_saves_for(ids,self.focused_restore_target(),cx)
    }
    pub(crate) fn show_imported_saves_for(&mut self,ids:Vec<String>,preferred:Option<maltoria_saves::identity::EntryKey>,cx:&mut Context<Self>){
        if self.demo || self.save_restore.busy() || ids.is_empty() {
            return;
        }
        self.leave_remote_panel();
        self.global_saves.home();
        self.global_saves.tab = Tab::Restore;
        if !self.global_saves_open() {
            self.open_preview_sheet(PreviewSheet::GlobalSaves, cx);
        }
        self.restore_ids_for(ids,preferred,cx);
    }

    pub(super) fn imported_actions(&self, cx: &Context<Self>) -> Div {
        let ids = self.global_saves.incoming.clone();
        row()
            .gap(px(theme::SPACE_MD))
            .items_center()
            .flex_wrap()
            .p(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_SM))
            .bg(rgba(theme::installed_bg()))
            .child(icon("circle-check", theme::ICON_MD).text_color(rgb(theme::installed_fg())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(theme::installed_fg()))
                    .child(s().save_center.imported),
            )
            .child(
                Button::new("import-restore")
                    .small()
                    .label(s().global_saves.restore_tab)
                    .disabled(self.global_saves.busy || self.save_restore.busy() || ids.is_empty())
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.show_imported_saves(ids.clone(), cx)
                        }),
                    ),
            )
            .child(
                Button::new("import-dismiss")
                    .ghost()
                    .small()
                    .icon(icon("x", theme::ICON_SM))
                    .tooltip(s().common.close)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.global_saves.incoming.clear();
                        this.global_saves.just_imported = false;
                        cx.notify()
                    })),
            )
    }

    pub(super) fn copy_summary(&self, cx: &Context<Self>) -> Div {
        let g = &self.global_saves;
        if let Some(plan) = &g.plan {
            let mut panel = col()
                .child(muted(s().save_remote.destination_step))
                .child(muted(s().save_remote.backup_games_progress(&plan.ids().len().to_string(), &plan.total.to_string())));
            for (id, row) in &g.data.sets {
                if (g.checked.is_empty() && row.container.is_some() || g.checked.contains(id)) && !plan.contains_set(id) {
                    panel = panel.child(muted(format!("{} · {}", s().common.skipped, row.target.game.title)));
                }
            }
            return panel;
        }
        let ids: HashSet<_> = g.selected_snapshots().into_iter().collect();
        let mut panel = col()
            .gap(px(theme::SPACE_XS))
            .child(muted(s().save_center.versions));
        let previous: HashSet<_> = g
            .selected_batch
            .iter()
            .flat_map(|b| &b.items)
            .filter(|i| i.status == Status::Previous)
            .filter_map(|item| item.snapshot_id.as_ref())
            .collect();
        let mut summaries = vec![];
        for v in g.data.versions.iter().filter(|v| ids.contains(&v.id)) {
            let label = if previous.contains(&v.id) {
                s().global_saves.previous
            } else if v.safety {
                s().save_packs.safety_copy
            } else {
                s().save_center.local
            };
            let owner = &g.data.sets[&v.set].target.game;
            summaries.push(format!(
                "{} · {} · {} · {} · {}",
                v.title,
                owner.account.as_deref().unwrap_or(&owner.backend),
                date(v.date),
                short_id(&v.id),
                label
            ));
        }
        for title in g.missing_selected() {
            summaries.push(format!("{} · {title}", s().common.skipped));
        }
        let count = summaries.len();
        if count == 0 {
            panel = panel.child(muted(s().saves.no_history));
        }
        for text in summaries
            .into_iter()
            .skip(g.pager(Pager::Main, count) * 50)
            .take(50)
        {
            panel = panel.child(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(theme::text()))
                    .child(text),
            );
        }
        panel.child(self.save_pager(Pager::Main, count, cx))
    }

    fn backup_configured(&mut self, cx: &mut Context<Self>) {
        let ids = self
            .global_saves
            .data
            .sets
            .iter()
            .filter(|(_, v)| v.container.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        self.collect_saves(ids, None, self.global_saves.tab == Tab::Library, cx)
    }

    /// Opens the destination page only. Uploading still needs a confirmation.
    pub(super) fn upload_all_latest(&mut self, cx: &mut Context<Self>) {
        self.navigate_saves(Tab::Copy, cx);
        self.global_saves.select_all_latest();
        self.navigate_saves(Tab::Remote, cx);
    }

    fn move_steps(&self, cx: &Context<Self>) -> Div {
        let h = &s().save_center;
        let g = &self.global_saves;
        let busy = g.busy || self.save_restore.busy();
        let step = |n: usize, title: &str, detail: Option<(String, bool)>, action: Button| {
            row()
                .items_center()
                .flex_wrap()
                .gap(px(theme::SPACE_MD))
                .child(pill_badge(n.to_string(), theme::badge_bg(), theme::badge_text(), None))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(180.))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::text()))
                                .child(title.to_owned()),
                        )
                        .when_some(detail, |d, (text, warn)| {
                            d.child(muted(text).when(warn, |d| d.text_color(rgb(theme::warning_fg()))))
                        }),
                )
                .child(action)
        };
        let configured = g.data.sets.values().any(|v| v.container.is_some());
        let partial = g.selected_batch.as_ref().is_some_and(|b| !b.complete());
        let state = if partial {
            Some((s().global_saves.partial.to_owned(), true))
        } else {
            g.backup_summary()
        };
        let old = col()
            .gap(px(theme::SPACE_MD))
            .child(step(
                1,
                h.move_backup,
                state,
                Button::new("move-backup")
                    .label(s().global_saves.backup_all)
                    .disabled(busy || !configured)
                    .on_click(cx.listener(|this, _, _, cx| this.backup_configured(cx))),
            ))
            .when(partial, |d| {
                d.child(row().justify_end().child(self.route_button(
                    "move-results",
                    s().saves.history,
                    "clock-3",
                    Tab::History,
                    cx,
                )))
            })
            .child(step(
                2,
                h.move_export,
                Some((s().migration.hint.to_owned(), false)),
                Button::new("save-migrate")
                    .primary()
                    .label(s().migration.export_here)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_archive_shelf(window, cx);
                        this.show_migration_controls();
                    })),
            ))
            .child(step(
                3,
                h.move_upload,
                None,
                Button::new("move-upload")
                    .label(h.upload_all)
                    .disabled(busy || g.data.sets.values().all(|v| v.latest.is_none()))
                    .on_click(cx.listener(|this, _, _, cx| this.upload_all_latest(cx))),
            ));
        let new = col()
            .gap(px(theme::SPACE_MD))
            .child(step(
                1,
                h.move_open,
                None,
                Button::new("save-receive")
                    .primary()
                    .label(s().migration.open)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.receive_library(window, cx))),
            ))
            .child(step(
                2,
                h.move_fetch,
                Some((s().google_setup.migrate_hint.to_owned(), false)),
                Button::new("move-fetch")
                    .label(s().save_remote.list_button)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.navigate_saves(Tab::Remote, cx))),
            ))
            .child(step(
                3,
                h.move_restore,
                None,
                Button::new("move-restore")
                    .label(s().global_saves.restore_tab)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ids = this.global_saves.incoming.clone();
                        if ids.is_empty() {
                            this.global_saves.clear_selection();
                            this.navigate_saves(Tab::Restore, cx);
                        } else {
                            this.show_imported_saves(ids, cx);
                        }
                    })),
            ));
        col()
            .gap(px(theme::SPACE_XL))
            .child(section_card(h.old_computer, None, old))
            .child(section_card(h.new_computer, None, new))
    }

    pub(super) fn save_routes(&self, cx: &Context<Self>) -> Div {
        let g = &self.global_saves;
        let t = &s().global_saves;
        let mut panel = col().gap(px(theme::SPACE_MD));
        let choices: &[(Tab, &str, &str, &str)] = match g.tab {
            Tab::Find => &[
                (
                    Tab::Restore,
                    "clock-3",
                    s().save_center.local,
                    s().saves.history,
                ),
                (
                    Tab::Packs,
                    "package",
                    t.pack_tab,
                    ".maltsave  ·  .maltbackup",
                ),
                (
                    Tab::Remote,
                    "cloud-upload",
                    s().save_remote.title,
                    s().save_remote.list_button,
                ),
            ],
            Tab::Copy => {
                panel = panel.child(self.copy_summary(cx));
                if g.selected_snapshots().is_empty() {
                    return panel;
                }
                &[
                    (
                        Tab::Packs,
                        "package",
                        t.pack_tab,
                        ".maltsave  ·  .maltbackup",
                    ),
                    (
                        Tab::Remote,
                        "cloud-upload",
                        s().save_remote.title,
                        "Google Drive  ·  OneDrive  ·  WebDAV",
                    ),
                ]
            }
            Tab::Tools => &[
                (
                    Tab::History,
                    "clock-3",
                    s().saves.history,
                    s().save_center.batch,
                ),
                (
                    Tab::Restore,
                    "refresh-cw",
                    t.restore_tab,
                    s().save_restore.recover,
                ),
                (Tab::Clean, "sliders-horizontal", t.clean, t.audit_action),
            ],
            _ => &[],
        };
        if g.tab == Tab::Transfer {
            return panel.child(self.move_steps(cx));
        }
        for (i, &(tab, glyph, label, detail)) in choices.iter().enumerate() {
            panel = panel.child(
                row()
                    .id(("save-route", i))
                    .items_center()
                    .cursor_pointer()
                    .gap(px(theme::SPACE_LG))
                    .p(px(theme::SPACE_XL))
                    .rounded(px(theme::RADIUS_MD))
                    .bg(rgb(theme::surface_container_low()))
                    .border_1()
                    .border_color(rgba(theme::section_border()))
                    .hover(|d| {
                        d.bg(rgba(theme::hover()))
                            .border_color(rgba(theme::accent_subtle_border()))
                    })
                    .child(icon(glyph, theme::ICON_LG).text_color(rgb(theme::accent_fg())))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(
                                div()
                                    .typ(theme::TypeRole::TitleMedium)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::text()))
                                    .child(label.to_owned()),
                            )
                            .child(muted(detail.to_owned())),
                    )
                    .child(icon("chevron-right", theme::ICON_MD).text_color(rgb(theme::subtext())))
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate_saves(tab, cx))),
            );
        }
        if g.tab == Tab::Find {
            panel = panel.child(
                row().child(
                    Button::new("find-library")
                        .small()
                        .ghost()
                        .icon(icon("folder", theme::ICON_SM))
                        .label(s().migration.open)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.receive_library(window, cx)),
                        ),
                ),
            );
        }
        panel
    }
}
