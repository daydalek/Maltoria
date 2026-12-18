//! Pack browsing is index-only. No import command accepts a game directory.
use crate::{
    controls::{col, muted, row},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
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
    Imported(Vec<String>, Vec<String>),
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
        if self.demo || self.save_packs.busy {
            return;
        }
        self.save_packs.busy = true;
        self.save_packs.status.clear();
        let job = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let scope = this.export_scope();
                let p = &mut this.save_packs;
                p.busy = false;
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
                        p.review = (r.scope == scope).then_some(r);
                    }
                    Ok(ResultPage::File(path)) => {
                        p.status = vec![format!("{} · {}", s().common.done, path.display())];
                        p.review = None;
                        p.include_history = false;
                    }
                    Ok(ResultPage::Imported(ok, failed)) => {
                        p.status = ok
                            .iter()
                            .map(|g| format!("{} · {g}", s().save_packs.imported))
                            .chain(failed)
                            .collect();
                        if !ok.is_empty() {
                            this.refresh_global_saves(cx);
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
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(s().save_packs.browse.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |this, cx| match result {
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
                                        | maltoria_saves::batch::Status::Failed => Some(format!(
                                            "{} · {}",
                                            s().common.skipped,
                                            i.game.title
                                        )),
                                        maltoria_saves::batch::Status::Previous => Some(format!(
                                            "{} · {}",
                                            s().global_saves.previous,
                                            i.game.title
                                        )),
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
                            &snapshot.id[..8]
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
        let dialog = cx.prompt_for_new_path(&home, Some(ext));
        cx.spawn(async move |this, cx| {
            let picked = dialog.await;
            let _ = this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(_)))
                    if (!extract && this.export_scope() != scope)
                        || (extract
                            && (this.save_packs.opened.as_ref().map(|o| &o.fingerprint)
                                != original.as_ref().map(|o| &o.fingerprint)
                                || this.save_packs.selected.len() != 1
                                || this.save_packs.selected.iter().next() != member.as_ref())) =>
                {
                    this.save_packs.review = None;
                    this.save_packs.status = vec![s().save_packs.changed.to_owned()];
                    cx.notify();
                }
                Ok(Ok(Some(dest))) => this.pack_job(cx, move || {
                    if extract {
                        let o = original.ok_or(io::ErrorKind::InvalidInput)?;
                        fresh(&o)?.extract(&member.ok_or(io::ErrorKind::InvalidInput)?, &dest)?;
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
            let mut ok = vec![];
            let mut failed = vec![];
            for g in o.games.iter().filter(|g| ids.contains(&g.game_id)) {
                let name = format!("{} · {}", g.title, &g.game_id[..8]);
                match r.import(&g.game_id, &repo) {
                    Ok(_) => ok.push(name),
                    Err(e) => {
                        failed.push(format!("{name}: {}", s().saves.io_error(&e.to_string())))
                    }
                }
            }
            Ok(ResultPage::Imported(ok, failed))
        })
    }
    pub(crate) fn save_pack_controls(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().save_packs;
        let c = &s().common;
        let p = &self.save_packs;
        let busy = p.busy;
        let mut view = col().gap(px(theme::SPACE_MD)).child(muted(t.hint)).child(
            row()
                .gap(px(theme::SPACE_SM))
                .flex_wrap()
                .child(
                    Button::new("pack-load")
                        .label(t.browse)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.open_pack_picker(cx))),
                )
                .child(
                    Button::new("pack-plan")
                        .label(t.preview_export)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.preflight_pack(cx))),
                )
                .when(self.global_saves.selected_batch.is_none(), |r| {
                    r.child(
                        Button::new("pack-history")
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
            view = view.child(muted(t.estimate(&crate::translation::format_bytes_human(
                r.report.estimated_bytes,
            ))));
            for label in &r.titles {
                view = view.child(muted(label.clone()));
            }
            for m in r.skipped.iter().chain(&r.report.missing) {
                view = view.child(muted(format!("{} · {m}", s().common.skipped)));
            }
            view = view.child(
                Button::new("pack-write")
                    .label(t.export)
                    .disabled(busy || r.report.games == 0 || !r.report.missing.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.save_pack_picker(false, cx))),
            );
        }
        if let Some(o) = &p.opened {
            view = view.child(muted(
                o.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string(),
            ));
            if let Some(input) = p.input.clone() {
                let field = input.clone();
                view = view.child(
                    row().child(div().flex_1().child(Input::new(&input))).child(
                        Button::new("pack-apply-search")
                            .label(c.search)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_packs.search =
                                    field.read(cx).value().trim().to_lowercase();
                                this.save_packs.page = 0;
                                cx.notify()
                            })),
                    ),
                );
            } else {
                view = view.child(Button::new("pack-start-search").label(c.search).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.save_packs.input =
                            Some(cx.new(|cx| {
                                InputState::new(window, cx).placeholder(s().common.search)
                            }));
                        cx.notify()
                    }),
                ));
            }
            for status in &o.unavailable {
                view = view.child(muted(status.clone()));
            }
            let mut count = 0;
            for g in &o.games {
                let label = format!(
                    "{} · {} · {} · {}",
                    g.title,
                    g.identity.backend,
                    g.identity.container_label.as_deref().unwrap_or(""),
                    &g.game_id[..8]
                );
                if !label.to_lowercase().contains(&p.search) {
                    continue;
                }
                let n = count;
                count += 1;
                if n / 30 != p.page {
                    continue;
                }
                let id = g.game_id.clone();
                view = view.child(
                    Button::new(("pack-member", n))
                        .label(label)
                        .disabled(busy)
                        .when(p.selected.contains(&id), |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.save_packs.selected.remove(&id) {
                                this.save_packs.selected.insert(id.clone());
                            }
                            cx.notify()
                        })),
                );
                if p.selected.contains(&g.game_id) {
                    for v in &g.versions {
                        let ts = stamp(v.created_at);
                        view = view.child(muted(format!(
                            "{ts} · {} · {}",
                            trigger_label(&v.reason),
                            &v.snapshot_id[..8]
                        )));
                    }
                }
            }
            view = view.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .flex_wrap()
                    .when(p.page > 0, |r| {
                        r.child(Button::new("pack-prev").label(c.previous_page).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.save_packs.page = this.save_packs.page.saturating_sub(1);
                                cx.notify()
                            }),
                        ))
                    })
                    .when((p.page + 1) * 30 < count, |r| {
                        r.child(
                            Button::new("pack-next")
                                .label(c.next_page)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_packs.page += 1;
                                    cx.notify()
                                })),
                        )
                    })
                    .child(
                        Button::new("pack-import")
                            .label(t.import)
                            .disabled(busy || p.selected.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.import_pack_selection(cx))),
                    )
                    .child(
                        Button::new("pack-extract")
                            .label(t.extract)
                            .disabled(busy || p.selected.len() != 1)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.save_pack_picker(true, cx)),
                            ),
                    ),
            );
        }
        if busy {
            view = view.child(muted(c.processing));
        }
        for status in &p.status {
            view = view.child(muted(status.clone()));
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
        cx.run_until_parked();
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
        cx.run_until_parked();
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
        cx.run_until_parked();
        let packed = PackReader::open(&dst).unwrap();
        assert_eq!(packed.index().len(), 1);
        assert_eq!(packed.index()[0].game_id, desired);
        std::fs::remove_file(dst).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
