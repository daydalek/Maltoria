//! Pack browsing is index-only. No import command accepts a game directory.
use crate::{
    controls::{TypeExt, col, icon, muted, pill_badge, row, section_card},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    spinner::Spinner,
};
use gpui_kit::{prelude::*, *};
use maltoria_saves::{
    batch::Batch,
    pack::{self, GameInfo, GameSelection, PackReader, Preflight},
};
use std::{collections::BTreeSet, io, path::PathBuf};

#[derive(Clone)]
struct Opened {
    path: PathBuf,
    fingerprint: String,
    games: Vec<GameInfo>,
    unavailable: Vec<String>,
}
#[derive(Clone)]
struct Export {
    selection: Vec<GameSelection>,
    batch: Option<Batch>,
}
#[derive(Clone, PartialEq, Eq)]
struct ExportScope {
    sets: BTreeSet<String>,
    versions: Vec<String>,
    missing: Vec<String>,
    batch: Option<String>,
    all_history: bool,
}
struct Prepared {
    scope: ExportScope,
    export: Export,
    report: Preflight,
    skipped: Vec<String>,
    titles: Vec<String>,
}
enum ResultPage {
    Opened(Opened),
    Prepared(Prepared),
    File(PathBuf),
    Imported(Vec<String>, Vec<String>, Vec<String>),
}
#[derive(Default)]
pub(crate) struct SavePacks {
    opened: Option<Opened>,
    selected: BTreeSet<String>,
    review: Option<Prepared>,
    busy: bool,
    status: Vec<String>,
    search: String,
    input: Option<Entity<InputState>>,
    page: usize,
    include_history: bool,
    auto_export: bool,
}
impl SavePacks {
    pub(super) fn reset_export(&mut self) {
        self.review = None;
        self.include_history = false;
        self.auto_export = false;
        self.status.clear();
    }
}
fn trigger_label(reason: &str) -> String {
    let t = &s().save_packs;
    match reason {
        "manual" => s().bottle.manual.into(),
        "legacy-manual" => t.legacy_reason(s().bottle.manual),
        "exit" => t.on_exit.into(),
        "legacy-exit" => t.legacy_reason(t.on_exit),
        "safety" => t.safety_copy.into(),
        _ => s().common.unknown.into(),
    }
}
fn stamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| ms.to_string())
}
fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}
fn fresh(opened: &Opened) -> io::Result<PackReader> {
    let r = PackReader::open(&opened.path)?;
    if r.fingerprint() != opened.fingerprint {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            s().save_packs.changed,
        ));
    }
    Ok(r)
}
impl WhiskyApp {
    fn export_scope(&self) -> ExportScope {
        ExportScope {
            sets: self.global_saves.checked_sets().into_iter().collect(),
            versions: self.global_saves.selected_snapshots(),
            missing: self.global_saves.missing_selected(),
            batch: self
                .global_saves
                .selected_batch
                .as_ref()
                .map(|b| b.id.clone()),
            all_history: self.save_packs.include_history,
        }
    }
    fn pack_job(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> io::Result<ResultPage> + Send + 'static,
    ) {
        if self.demo || self.save_packs.busy || self.save_restore.busy() {
            return;
        }
        let outgoing = self.global_saves.exporting();
        let generation = self.preview_sheet_generation;
        self.save_packs.busy = true;
        self.save_packs.status.clear();
        let job = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let scope = this.export_scope();
                let p = &mut this.save_packs;
                p.busy = false;
                if outgoing != this.global_saves.exporting() || generation != this.preview_sheet_generation {
                    match result {
                        Ok(ResultPage::Imported(ok, failed, versions)) => {
                            if !ok.is_empty() {
                                this.global_saves.imported_versions(versions);
                                this.refresh_visible_save(cx);
                                this.refresh_global_saves(cx);
                            }
                            this.show_notice(if failed.is_empty() { s().save_center.imported } else { s().save_remote.failed_hint }, cx);
                        }
                        Ok(ResultPage::File(_)) => this.show_notice(s().common.done, cx),
                        Err(_) => this.show_notice(s().save_remote.failed_hint, cx),
                        _ => {}
                    }
                    cx.notify();
                    return;
                }
                match result {
                    Ok(ResultPage::Opened(o)) => {
                        p.opened = Some(o);
                        p.selected.clear();
                        p.search.clear();
                        p.input = None;
                        p.page = 0;
                        p.review = None;
                    }
                    Ok(ResultPage::Prepared(r)) => {
                        let ready = r.scope == scope;
                        p.review = ready.then_some(r);
                        let should_export = std::mem::take(&mut p.auto_export);
                        if ready && should_export {
                            this.save_pack_picker(false, cx);
                            return;
                        }
                    }
                    Ok(ResultPage::File(path)) => {
                        p.status = vec![format!("{} · {}", s().common.done, path.display())];
                        p.review = None;
                        p.include_history = false;
                    }
                    Ok(ResultPage::Imported(ok, failed, versions)) => {
                        let complete = failed.is_empty();
                        p.status = ok
                            .iter()
                            .map(|g| format!("{} · {g}", s().save_packs.imported))
                            .chain(failed)
                            .collect();
                        if !ok.is_empty() {
                            this.global_saves.imported_versions(versions.clone());
                            this.refresh_visible_save(cx);
                            this.refresh_global_saves(cx);
                            if complete && !versions.is_empty() { this.show_imported_saves(versions, cx); }
                        }
                    }
                    Err(e) => {
                        p.status = vec![s().saves.io_error(&e.to_string())];
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn open_pack_picker(&mut self, cx: &mut Context<Self>) {
        if self.demo || self.save_packs.busy {
            return;
        }
        self.save_packs.busy = true;
        cx.notify();
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(s().save_packs.browse.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |this, cx| {
                this.save_packs.busy = false;
                cx.notify();
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.pack_job(cx, move || {
                                let p = PackReader::open(&path)?;
                                Ok(ResultPage::Opened(Opened {
                                    path,
                                    fingerprint: p.fingerprint(),
                                    games: p.index().to_vec(),
                                    unavailable: p
                                        .batch()
                                        .into_iter()
                                        .flat_map(|b| b.items.iter())
                                        .filter_map(|i| match i.status {
                                            maltoria_saves::batch::Status::Skipped
                                            | maltoria_saves::batch::Status::Failed => {
                                                Some(format!(
                                                    "{} · {}",
                                                    s().common.skipped,
                                                    i.game.title
                                                ))
                                            }
                                            maltoria_saves::batch::Status::Previous => {
                                                Some(format!(
                                                    "{} · {}",
                                                    s().global_saves.previous,
                                                    i.game.title
                                                ))
                                            }
                                            _ => None,
                                        })
                                        .collect(),
                                }))
                            });
                        }
                    }
                    Ok(Ok(None)) => (),
                    v => {
                        this.save_packs.status = vec![s().saves.io_error(&format!("{v:?}"))];
                        cx.notify();
                    }
                }
            });
        })
        .detach()
    }
    fn preflight_pack(&mut self, cx: &mut Context<Self>) {
        let scope = self.export_scope();
        let ids = scope.versions.clone();
        let batch = self.global_saves.selected_batch.clone();
        let history = self.save_packs.include_history;
        self.save_packs.review = None;
        let missing = self.global_saves.missing_selected();
        self.pack_job(cx, move || {
            let repo = crate::saves::store()?;
            let skipped = missing;
            let selection = if let Some(b) = &batch {
                pack::batch_selection(b)
            } else {
                let mut selected = pack::select(&repo, &ids)?;
                if history {
                    let all = repo.list_snapshots()?;
                    for g in &mut selected {
                        g.snapshot_ids = all
                            .iter()
                            .filter(|s| s.game.set_id == g.game_id)
                            .map(|s| s.id.clone())
                            .collect();
                    }
                }
                selected
            };
            let report = if selection.is_empty() {
                Preflight::default()
            } else {
                pack::preflight(&selection, &repo)?
            };
            let mut titles = vec![];
            for g in &selection {
                for id in &g.snapshot_ids {
                    if let Ok(snapshot) = repo.read_snapshot(id) {
                        titles.push(format!(
                            "{} · {} · {}",
                            snapshot.game.title,
                            stamp(snapshot.created_ms),
                            short_id(&snapshot.id)
                        ));
                    }
                }
            }
            Ok(ResultPage::Prepared(Prepared {
                scope,
                export: Export { selection, batch },
                skipped,
                report,
                titles,
            }))
        })
    }
    fn save_pack_picker(&mut self, extract: bool, cx: &mut Context<Self>) {
        if self.demo || self.save_packs.busy {
            return;
        }
        let original = self.save_packs.opened.clone();
        let member = self.save_packs.selected.iter().next().cloned();
        let scope = self.export_scope();
        let plan = self
            .save_packs
            .review
            .as_ref()
            .filter(|r| r.scope == scope)
            .map(|r| r.export.clone());
        if !extract && plan.is_none() {
            return;
        }
        let library = !extract
            && plan
                .as_ref()
                .is_some_and(|p| p.batch.is_some() || p.selection.len() > 1);
        let ext = if library {
            "library.maltbackup"
        } else {
            "game.maltsave"
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        self.save_packs.busy = true;
        cx.notify();
        let dialog = cx.prompt_for_new_path(&home, Some(ext));
        cx.spawn(async move |this, cx| {
            let picked = dialog.await;
            let _ = this.update(cx, |this, cx| {
                this.save_packs.busy = false;
                cx.notify();
                match picked {
                    Ok(Ok(Some(_)))
                        if (!extract && this.export_scope() != scope)
                            || (extract
                                && (this.save_packs.opened.as_ref().map(|o| &o.fingerprint)
                                    != original.as_ref().map(|o| &o.fingerprint)
                                    || this.save_packs.selected.len() != 1
                                    || this.save_packs.selected.iter().next()
                                        != member.as_ref())) =>
                    {
                        this.save_packs.review = None;
                        this.save_packs.status = vec![s().save_packs.changed.to_owned()];
                        cx.notify();
                    }
                    Ok(Ok(Some(dest))) => this.pack_job(cx, move || {
                        if extract {
                            let o = original.ok_or(io::ErrorKind::InvalidInput)?;
                            fresh(&o)?
                                .extract(&member.ok_or(io::ErrorKind::InvalidInput)?, &dest)?;
                        } else {
                            let p = plan.ok_or(io::ErrorKind::InvalidInput)?;
                            let repo = crate::saves::store()?;
                            if let Some(b) = p.batch {
                                pack::export_batch(&dest, &b, &repo)?;
                            } else {
                                pack::export(&dest, &p.selection, &repo)?;
                            }
                        }
                        Ok(ResultPage::File(dest))
                    }),
                    Ok(Ok(None)) => (),
                    v => {
                        this.save_packs.status = vec![s().saves.io_error(&format!("{v:?}"))];
                        cx.notify();
                    }
                }
            });
        })
        .detach()
    }
    fn import_pack_selection(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.save_packs.opened.clone() else {
            return;
        };
        let ids = self.save_packs.selected.clone();
        if ids.is_empty() {
            return;
        }
        self.pack_job(cx, move || {
            let mut r = fresh(&o)?;
            let repo = crate::saves::store()?;
            let mut versions = vec![];
            let mut ok = vec![];
            let mut failed = vec![];
            for g in o.games.iter().filter(|g| ids.contains(&g.game_id)) {
                let name = format!("{} · {}", g.title, short_id(&g.game_id));
                match r.import(&g.game_id, &repo) {
                    Ok(ids) => {
                        versions.extend(ids);
                        ok.push(name)
                    }
                    Err(e) => {
                        failed.push(format!("{name}: {}", s().saves.io_error(&e.to_string())))
                    }
                }
            }
            Ok(ResultPage::Imported(ok, failed, versions))
        })
    }
    pub(crate) fn save_pack_controls(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().save_packs;
        let c = &s().common;
        let p = &self.save_packs;
        let busy = p.busy || self.save_restore.busy();

        // 1. Export section card
        let mut export_body = col().gap(px(theme::SPACE_MD)).child(
            row()
                .gap(px(theme::SPACE_SM))
                .flex_wrap()
                .items_center()
                .child(
                    Button::new("pack-export-direct")
                        .primary()
                        .icon(icon("download", theme::ICON_SM))
                        .label(t.export)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this
                                .save_packs
                                .review
                                .as_ref()
                                .is_some_and(|r| r.scope == this.export_scope())
                            {
                                this.save_pack_picker(false, cx);
                            } else {
                                this.save_packs.auto_export = true;
                                this.preflight_pack(cx);
                            }
                        })),
                )
                .child(
                    Button::new("pack-plan")
                        .ghost()
                        .icon(icon("package", theme::ICON_SM))
                        .label(t.preview_export)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_packs.auto_export = false;
                            this.preflight_pack(cx)
                        })),
                )
                .when(self.global_saves.selected_batch.is_none(), |r| {
                    r.child(
                        Button::new("pack-history")
                            .icon(icon("clock-3", theme::ICON_SM))
                            .label(t.include_history)
                            .disabled(busy)
                            .when(p.include_history, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let p = &mut this.save_packs;
                                p.include_history = !p.include_history;
                                p.review = None;
                                cx.notify()
                            })),
                    )
                }),
        );

        if let Some(r) = p.review.as_ref().filter(|r| r.scope == self.export_scope()) {
            let mut review_box = col()
                .gap(px(theme::SPACE_SM))
                .p(px(theme::SPACE_LG))
                .rounded(px(theme::RADIUS_SM))
                .bg(rgba(theme::card_bg()))
                .border_1()
                .border_color(rgba(theme::accent_subtle_border()))
                .child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .items_center()
                        .child(pill_badge(
                            t.estimate(&crate::translation::format_bytes_human(
                                r.report.estimated_bytes,
                            )),
                            theme::accent_subtle_bg(),
                            theme::accent_fg(),
                            Some(theme::accent_subtle_border()),
                        ))
                        .child(div().flex_1())
                        .child(
                            Button::new("pack-write")
                                .primary()
                                .small()
                                .icon(icon("download", theme::ICON_SM))
                                .label(t.export)
                                .disabled(
                                    busy || r.report.games == 0 || !r.report.missing.is_empty(),
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.save_pack_picker(false, cx)),
                                ),
                        ),
                );
            for label in &r.titles {
                review_box = review_box.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_XS))
                        .rounded(px(theme::RADIUS_XS))
                        .bg(rgba(theme::card_bg_subtle()))
                        .items_center()
                        .child(icon("clock-3", theme::ICON_XS).text_color(rgb(theme::subtext())))
                        .child(
                            muted(label.clone())
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::LabelLarge)
                                .truncate(),
                        ),
                );
            }
            for m in r.skipped.iter().chain(&r.report.missing) {
                review_box = review_box.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_XS))
                        .rounded(px(theme::RADIUS_XS))
                        .bg(rgba(theme::warning_bg()))
                        .border_1()
                        .border_color(rgba(theme::warning_border()))
                        .items_center()
                        .child(
                            icon("triangle-alert", theme::ICON_XS)
                                .text_color(rgb(theme::warning_fg())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::LabelLarge)
                                .text_color(rgb(theme::warning_fg()))
                                .truncate()
                                .child(format!("{} · {m}", s().common.skipped)),
                        ),
                );
            }
            export_body = export_body.child(review_box);
        }

        // 2. Open & Import section card
        let mut import_body = col().gap(px(theme::SPACE_MD)).child(
            row()
                .gap(px(theme::SPACE_SM))
                .flex_wrap()
                .items_center()
                .child(
                    Button::new("pack-load")
                        .icon(icon("folder", theme::ICON_SM))
                        .label(t.browse)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.open_pack_picker(cx))),
                )
                .when_some(p.opened.as_ref(), |r, o| {
                    let fname = o
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    r.child(
                        row()
                            .gap(px(theme::SPACE_XS))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XS))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::accent_subtle_bg()))
                            .border_1()
                            .border_color(rgba(theme::accent_subtle_border()))
                            .items_center()
                            .child(
                                icon("package", theme::ICON_SM).text_color(rgb(theme::accent_fg())),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::accent_fg()))
                                    .child(fname),
                            ),
                    )
                }),
        );

        if let Some(o) = &p.opened {
            if let Some(input) = p.input.clone() {
                let field_click = input.clone();
                let field_enter = input.clone();
                import_body = import_body.child(
                    row()
                        .id("pack-search-row")
                        .gap(px(theme::SPACE_SM))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "enter" {
                                this.save_packs.search =
                                    field_enter.read(cx).value().trim().to_lowercase();
                                this.save_packs.page = 0;
                                cx.notify();
                            }
                        }))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&input)
                                    .prefix(
                                        icon("search", theme::ICON_SM)
                                            .text_color(rgb(theme::muted_color())),
                                    )
                                    .cleanable(true),
                            ),
                        )
                        .child(Button::new("pack-apply-search").label(c.search).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.save_packs.search =
                                    field_click.read(cx).value().trim().to_lowercase();
                                this.save_packs.page = 0;
                                cx.notify()
                            }),
                        )),
                );
            } else {
                import_body = import_body.child(
                    row().child(
                        Button::new("pack-start-search")
                            .small()
                            .icon(icon("search", theme::ICON_SM))
                            .label(c.search)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let input = cx.new(|cx| {
                                    InputState::new(window, cx).placeholder(s().common.search)
                                });
                                cx.subscribe(&input, |this, input, event: &gpui_kit::component::input::InputEvent, cx| {
                                    if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                                        let current = input.read(cx).value().trim().to_lowercase();
                                        if current.is_empty() && !this.save_packs.search.is_empty() {
                                            this.save_packs.search.clear();
                                            this.save_packs.page = 0;
                                            cx.notify();
                                        }
                                    }
                                })
                                .detach();
                                this.save_packs.input = Some(input);
                                cx.notify()
                            })),
                    ),
                );
            }

            if !o.unavailable.is_empty() {
                let mut warn_box = col()
                    .gap(px(theme::SPACE_XS))
                    .p(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::warning_bg()))
                    .border_1()
                    .border_color(rgba(theme::warning_border()));
                for status in &o.unavailable {
                    warn_box = warn_box.child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .items_center()
                            .child(
                                icon("triangle-alert", theme::ICON_XS)
                                    .text_color(rgb(theme::warning_fg())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(theme::warning_fg()))
                                    .child(status.clone()),
                            ),
                    );
                }
                import_body = import_body.child(warn_box);
            }

            let filtered: Vec<_> = o
                .games
                .iter()
                .filter(|g| {
                    let container_lbl = g.identity.container_label.as_deref().unwrap_or("");
                    let search_blob = format!(
                        "{} · {} · {} · {}",
                        g.title,
                        g.identity.backend,
                        container_lbl,
                        short_id(&g.game_id)
                    );
                    search_blob.to_lowercase().contains(&p.search)
                })
                .collect();
            let count = filtered.len();
            let current_page = p.page.min(count.saturating_sub(1) / 30);
            if !p.selected.is_empty() {
                let visible = filtered.iter().skip(current_page * 30).take(30)
                    .filter(|g| p.selected.contains(&g.game_id)).count();
                let names = o.games.iter().filter(|g| p.selected.contains(&g.game_id))
                    .map(|g| format!("{} ({})", g.title, short_id(&g.game_id)))
                    .collect::<Vec<_>>().join(" · ");
                import_body = import_body.child(row().items_center().gap(px(theme::SPACE_SM))
                    .child(muted(t.selection_summary(p.selected.len() - visible, p.selected.len())))
                    .child(Button::new("pack-clear-selected").small().label(c.clear_selection)
                        .disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                            this.save_packs.selected.clear();
                            cx.notify();
                        }))))
                    .child(muted(names));
            }
            let mut members = col().gap(px(theme::SPACE_SM));
            for (n, g) in filtered.into_iter().enumerate() {
                if n / 30 != current_page {
                    continue;
                }
                let container_lbl = g.identity.container_label.as_deref().unwrap_or("");
                let id = g.game_id.clone();
                let selected = p.selected.contains(&id);
                let mut item_col = col().gap(px(theme::SPACE_XS)).child(
                    row()
                        .id(("pack-member", n))
                        .w_full()
                        .gap(px(theme::SPACE_MD))
                        .p(px(theme::SPACE_LG))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(if selected {
                            theme::accent_subtle_bg()
                        } else {
                            theme::card_bg_subtle()
                        }))
                        .border_1()
                        .border_color(rgba(if selected {
                            theme::accent_subtle_border()
                        } else {
                            theme::card_border()
                        }))
                        .items_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(theme::hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.save_packs.busy {
                                return;
                            }
                            if !this.save_packs.selected.remove(&id) {
                                this.save_packs.selected.insert(id.clone());
                            }
                            cx.notify()
                        }))
                        .child(
                            div()
                                .size(px(18.))
                                .flex_shrink_0()
                                .rounded(px(theme::RADIUS_XS))
                                .border_1()
                                .border_color(rgba(if selected {
                                    theme::accent_subtle_border()
                                } else {
                                    theme::surface_border()
                                }))
                                .bg(rgba(if selected {
                                    theme::accent_subtle_hover()
                                } else {
                                    theme::card_bg()
                                }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |b| {
                                    b.child(
                                        icon("check", theme::ICON_SM)
                                            .text_color(rgb(theme::accent_fg())),
                                    )
                                }),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(theme::SPACE_XS))
                                .child(
                                    div()
                                        .typ(theme::TypeRole::BodyMedium)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme::text()))
                                        .truncate()
                                        .child(g.title.clone()),
                                )
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_XS))
                                        .flex_wrap()
                                        .child(pill_badge(
                                            g.identity.backend.clone(),
                                            theme::badge_bg(),
                                            theme::badge_text(),
                                            None,
                                        ))
                                        .when(!container_lbl.is_empty(), |r| {
                                            r.child(pill_badge(
                                                container_lbl.to_owned(),
                                                theme::card_bg(),
                                                theme::subtext(),
                                                Some(theme::card_border()),
                                            ))
                                        })
                                        .child(pill_badge(
                                            short_id(&g.game_id).to_owned(),
                                            theme::card_bg(),
                                            theme::muted_color(),
                                            Some(theme::card_border()),
                                        )),
                                ),
                        ),
                );
                if selected && !g.versions.is_empty() {
                    let mut ver_list = col()
                        .gap(px(theme::SPACE_XS))
                        .ml(px(theme::SPACE_2XL))
                        .pl(px(theme::SPACE_MD))
                        .border_l_2()
                        .border_color(rgba(theme::accent_subtle_border()));
                    for v in &g.versions {
                        ver_list = ver_list.child(
                            row()
                                .gap(px(theme::SPACE_SM))
                                .items_center()
                                .child(muted(stamp(v.created_at)).typ(theme::TypeRole::LabelMedium))
                                .child(pill_badge(
                                    trigger_label(&v.reason),
                                    theme::badge_bg(),
                                    theme::badge_text(),
                                    None,
                                ))
                                .child(
                                    muted(short_id(&v.snapshot_id).to_owned())
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelMedium),
                                ),
                        );
                    }
                    item_col = item_col.child(ver_list);
                }
                members = members.child(item_col);
            }
            import_body = import_body.child(members).child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .flex_wrap()
                    .items_center()
                    .when(p.page > 0, |r| {
                        r.child(
                            Button::new("pack-prev")
                                .small()
                                .label(c.previous_page)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_packs.page = this.save_packs.page.saturating_sub(1);
                                    cx.notify()
                                })),
                        )
                    })
                    .when((p.page + 1) * 30 < count, |r| {
                        r.child(
                            Button::new("pack-next")
                                .small()
                                .label(c.next_page)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_packs.page += 1;
                                    cx.notify()
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("pack-extract")
                            .label(t.extract)
                            .disabled(busy || p.selected.len() != 1)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.save_pack_picker(true, cx)),
                            ),
                    )
                    .child(
                        Button::new("pack-import")
                            .primary()
                            .icon(icon("download", theme::ICON_SM))
                            .label(t.import)
                            .disabled(busy || p.selected.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.import_pack_selection(cx))),
                    ),
            );
        }

        let mut view = col()
            .gap(px(theme::SPACE_XL))
            .when(self.global_saves.exporting(), |d| {
                d.child(section_card(t.export, None, export_body))
            })
            .when(!self.global_saves.exporting(), |d| {
                d.child(section_card(t.import, Some(t.hint.into()), import_body))
            });

        if busy {
            view = view.child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .items_center()
                    .child(Spinner::new().with_size(px(14.)))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .text_color(rgb(theme::accent_fg()))
                            .child(c.processing),
                    ),
            );
        }
        if !p.status.is_empty() {
            let mut status_box = col()
                .gap(px(theme::SPACE_XS))
                .p(px(theme::SPACE_LG))
                .rounded(px(theme::RADIUS_SM))
                .bg(rgba(theme::card_bg_subtle()))
                .border_1()
                .border_color(rgba(theme::card_border()));
            for status in &p.status {
                status_box = status_box.child(
                    muted(status.clone())
                        .typ_leading(theme::TypeRole::LabelLarge)
                        .text_color(rgb(theme::text())),
                );
            }
            view = view.child(status_box);
        }
        view.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Export, PackReader, Preflight, Prepared, WhiskyApp};

    #[gpui_kit::test]
    fn export_uses_only_the_scope_reviewed_before_and_after_the_native_picker(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let dest =
            std::env::temp_dir().join(format!("malt-review-{}.maltsave", uuid::Uuid::new_v4()));
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let view =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        view.update(cx, |app, _, cx| {
            app.save_packs.review = Some(Prepared {
                scope: app.export_scope(),
                export: Export {
                    selection: vec![],
                    batch: None,
                },
                report: Preflight::default(),
                skipped: vec![],
                titles: vec![],
            });
            app.save_packs.include_history = true;
            app.save_pack_picker(false, cx);
        })
        .unwrap();
        assert!(
            !cx.did_prompt_for_new_path(),
            "a changed review cannot open the native picker"
        );

        view.update(cx, |app, _, cx| {
            app.save_packs.include_history = false;
            app.save_pack_picker(false, cx);
        })
        .unwrap();
        assert!(
            cx.did_prompt_for_new_path(),
            "an unchanged review can choose a destination"
        );
        view.update(cx, |app, _, _| app.save_packs.include_history = true)
            .unwrap();
        cx.simulate_new_path_selection(|_| Some(dest.clone()));
        crate::saves::await_save_worker(cx, view, |app| app.save_packs.busy);
        view.update(cx, |app, _, _| {
            assert!(app.save_packs.review.is_none());
            assert_eq!(app.save_packs.status, [crate::i18n::s().save_packs.changed]);
            assert!(!app.save_packs.busy);
        })
        .unwrap();
        assert!(!dest.exists());
    }

    #[gpui_kit::test]
    fn native_picker_preview_and_extract_do_not_require_an_install(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let input = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/maltoria-saves/tests/pack_fixtures/v1.maltbackup");
        let dir = std::env::temp_dir().join(format!("malt-pack-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let dst = dir.join("selected.maltsave");
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let view =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        view.update(cx, |app, _, cx| app.open_pack_picker(cx))
            .unwrap();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|opts| {
            assert!(opts.files && !opts.directories && !opts.multiple);
            Some(vec![input])
        });
        crate::saves::await_save_worker(cx, view, |app| app.save_packs.busy);
        let desired = view
            .update(cx, |app, _, cx| {
                let opened = app.save_packs.opened.as_ref().unwrap();
                assert_eq!(opened.games.len(), 2);
                let id = opened.games[1].game_id.clone();
                assert!(app.save_packs.selected.is_empty());
                app.save_packs.selected.insert(id.clone());
                app.save_pack_picker(true, cx);
                id
            })
            .unwrap();
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| Some(dst.clone()));
        crate::saves::await_save_worker(cx, view, |app| app.save_packs.busy);
        let packed = PackReader::open(&dst).unwrap();
        assert_eq!(packed.index().len(), 1);
        assert_eq!(packed.index()[0].game_id, desired);
        std::fs::remove_file(dst).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
