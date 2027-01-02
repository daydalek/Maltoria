//! Reassociating a moved installation only edits local ownership hints. It
//! never writes game files and never derives a writable path from an archive.
use crate::{
    controls::{TypeExt, col, divider_line, icon, muted, pill_badge, row, section_card},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use maltoria_saves::{
    Snapshot,
    identity::{CatalogEntry, Installation, Registry, Work},
};
use std::{io, path::PathBuf};

#[derive(Default)]
pub(crate) struct RelinkState {
    set: String,
    original: Option<Installation>,
    archived: Option<Snapshot>,
    list: bool,
    pub(super) page: usize,
    pub(super) search: String,
    pub(super) search_input: Option<Entity<InputState>>,
    candidate: Option<CatalogEntry>,
    folder: Option<(String, PathBuf)>,
    picker: Option<(String, String)>,
    error: Option<String>,
    stale: bool,
    generation: u64,
    busy: bool,
}

impl RelinkState {
    pub(crate) fn cancel(&mut self) {
        let generation = self.generation.wrapping_add(1);
        *self = Self {
            generation,
            ..Default::default()
        };
    }
}
fn work_hint(work: &Work) -> String {
    let mut details = vec![work.source.clone()];
    if let Some(title) = &work.original_title {
        details.push(title.clone());
    }
    if let Some(developer) = &work.developer {
        details.push(developer.clone());
    }
    if let Some(app) = &work.launch_steam_app_id {
        details.push(s().save_identity.launch_id(app));
    }
    if !work.bindings.is_empty() {
        let ids = work
            .bindings
            .iter()
            .map(|(p, id)| format!("{p}: {id}"))
            .collect::<Vec<_>>()
            .join(", ");
        details.push(s().save_identity.bindings(&ids));
    }
    details.join(" · ")
}

impl WhiskyApp {
    pub(super) fn load_relink(&mut self, set: String, cx: &mut Context<Self>) {
        let generation = self.save_relink.generation.wrapping_add(1);
        self.save_relink = RelinkState {
            set: set.clone(),
            busy: true,
            list: true,
            generation,
            ..Default::default()
        };
        let root = self.global_store_root();
        let job = cx.background_executor().spawn(async move {
            let repo = maltoria_saves::Repository::open(root?)?;
            let mut registry = Registry::read(repo.root())?;
            let mut history = repo.list_snapshots()?;
            history.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
            let archived = history.into_iter().find(|s| s.game.set_id == set);
            // Preview only. No user file or registry is changed.
            if let Some(a) = &archived {
                registry.remember_import(&a.game, &a.locations)?;
            }
            let install = registry
                .installations
                .into_iter()
                .find(|i| i.sets.iter().any(|s| s.id == set))
                .ok_or(io::ErrorKind::NotFound)?;
            Ok::<_, io::Error>((install, archived))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let w = &mut this.save_relink;
                if w.generation != generation {
                    return;
                }
                w.busy = false;
                match result {
                    Ok((i, a)) => {
                        w.original = Some(i);
                        w.archived = a
                    }
                    Err(e) => w.error = Some(crate::saves::describe_error(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    fn choose_relink(&mut self, container: String, entry: String, cx: &mut Context<Self>) {
        let w = &mut self.save_relink;
        w.generation = w.generation.wrapping_add(1);
        let generation = w.generation;
        w.busy = true;
        w.candidate = None;
        w.folder = None;
        w.error = None;
        let rx = self.bridge.save_context(&container, &entry);
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                let w = &mut this.save_relink;
                if w.generation != generation {
                    return;
                }
                w.busy = false;
                w.list = false;
                w.candidate = result;
                if w.candidate.is_none() {
                    w.error = Some(s().save_identity.helper_needed.to_owned());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(crate) fn finish_relink_picker(
        &mut self,
        purpose: &str,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let w = &mut self.save_relink;
        let Some((token, loc)) = &w.picker else {
            return;
        };
        if token != purpose || self.global_saves.checked_sets() != vec![w.set.clone()] {
            return;
        }
        if let [path] = paths.as_slice() {
            w.folder = Some((loc.clone(), path.into()));
            w.candidate = None;
            w.list = false;
        }
        w.picker = None;
        cx.notify()
    }
    fn commit_relink(&mut self, cx: &mut Context<Self>) {
        let w = &mut self.save_relink;
        if w.busy || w.stale || self.global_saves.checked_sets() != vec![w.set.clone()] {
            return;
        }
        let Some(before) = w.original.clone() else {
            return;
        };
        let set = w.set.clone();
        let candidate = w.candidate.clone();
        let folder = w.folder.clone();
        let archived = w.archived.clone();
        w.busy = true;
        w.error = None;
        let generation = w.generation;
        let next = set.clone();
        let verify = candidate
            .as_ref()
            .map(|c| self.bridge.save_context(&c.key.container, &c.key.entry));
        let root = self.global_store_root();
        let job = cx.background_executor().spawn(async move {
            if let Some(rx) = verify {
                let live = rx.recv().await.ok().flatten();
                if live.is_none() || live != candidate {
                    return Err(io::Error::other("installation changed; select it again"));
                }
            }
            let repo = maltoria_saves::Repository::open(root?)?;
            let _guard = repo.lock()?;
            // A confirmed catalog candidate with logical roots can be linked
            // directly to this installation without asking for each folder.
            if let (Some(target),Some(snap),None)=(&candidate,&archived,&folder)

            {
                return Ok(Some((snap.id.clone(),target.key.clone())));
            }
            Registry::update(repo.root(), |registry| {
                if let Some(a) = &archived {
                    registry.remember_import(&a.game, &a.locations)?;
                }
                let current = registry.installations.iter().find(|i| i.id == before.id);
                if current != Some(&before) {
                    return Err(io::Error::other(
                        "association changed; refresh before continuing",
                    ));
                }
                match (candidate, folder) {
                    (Some(target), None) => registry.bind_catalog(&set, &target, archived.as_ref()),
                    (None, Some((loc, path))) if before.key.is_some() => {
                        registry.bind_folder(&set, &loc, &path, repo.root())
                    }
                    _ => Err(io::Error::other("no confirmed association")),
                }
            })?;
            Ok(None)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.save_relink.generation != generation {
                    return;
                }
                this.save_relink.busy = false;
                match result {
                    Ok(Some((snapshot,key))) => {
                        this.show_imported_saves_for(vec![snapshot],Some(key),cx);
                    }
                    Ok(None) => {
                        this.show_notice(s().save_identity.links_saved, cx);
                        this.load_relink(next, cx);
                        this.refresh_global_saves(cx);
                    }
                    Err(e) => {
                        let raw = e.to_string();
                        if raw.contains("association changed") || raw.contains("installation changed") {
                            this.save_relink.stale = true;
                            this.save_relink.candidate = None;
                            this.save_relink.folder = None;
                            this.save_relink.picker = None;
                            this.save_relink.list = false;
                        }
                        this.save_relink.error = Some(crate::saves::describe_error(&e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn save_relink_controls(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().save_identity;
        let c = &s().common;
        let keys = self.global_saves.checked_sets();
        let [key] = keys.as_slice() else {
            return section_card(
                t.relink,
                None,
                row()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .child(icon("info", theme::ICON_SM).text_color(rgb(theme::muted_color())))
                    .child(muted(t.choose_single).typ(theme::TypeRole::BodyMedium)),
            )
            .into_any_element();
        };

        let mut body = col().gap(px(theme::SPACE_MD));
        let w = &self.save_relink;
        if &w.set != key || w.original.is_none() {
            let key = key.clone();
            body = body.child(
                row().child(
                    Button::new("relink-load")
                        .small()
                        .icon(icon("refresh-cw", theme::ICON_SM))
                        .label(t.relink)
                        .disabled(w.busy)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.load_relink(key.clone(), cx)),
                        ),
                ),
            );
            if w.set == keys[0]
                && let Some(e) = &w.error
            {
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::danger_bg()))
                        .border_1()
                        .border_color(rgba(theme::danger_border()))
                        .items_center()
                        .child(
                            icon("triangle-alert", theme::ICON_SM)
                                .text_color(rgb(theme::danger_fg())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .typ(theme::TypeRole::LabelLarge)
                                .text_color(rgb(theme::danger_fg()))
                                .child(e.clone()),
                        ),
                );
            }
            return section_card(t.relink, Some(t.relink_hint.into()), body).into_any_element();
        }

        let i = w.original.as_ref().unwrap();
        let Some(set) = i.sets.iter().find(|v| v.id == *key) else {
            return section_card(t.relink, Some(t.relink_hint.into()), body).into_any_element();
        };

        // Current binding summary card
        let mut current_box = col()
            .gap(px(theme::SPACE_XS))
            .p(px(theme::SPACE_LG))
            .rounded(px(theme::RADIUS_SM))
            .bg(rgba(theme::card_bg_subtle()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .child(
                row()
                    .gap(px(theme::SPACE_XS))
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::text()))
                            .child(i.work.title.clone()),
                    )
                    .child(pill_badge(
                        i.container_name.clone(),
                        theme::badge_bg(),
                        theme::badge_text(),
                        None,
                    ))
                    .child(pill_badge(
                        set.backend.clone(),
                        theme::card_bg(),
                        theme::subtext(),
                        Some(theme::card_border()),
                    ))
                    .child(pill_badge(
                        set.account.as_deref().unwrap_or("—"),
                        theme::card_bg(),
                        theme::muted_color(),
                        Some(theme::card_border()),
                    )),
            )
            .child(muted(work_hint(&i.work)).typ(theme::TypeRole::LabelMedium));
        if let Some(k) = &i.key {
            current_box = current_box.child(
                muted(format!("{} · {}", k.container, k.entry))
                    .font_family("monospace")
                    .typ(theme::TypeRole::LabelMedium)
                    .truncate(),
            );
        }
        body = body.child(current_box);

        if let Some(e) = &w.error {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_SM))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::danger_bg()))
                    .border_1()
                    .border_color(rgba(theme::danger_border()))
                    .items_center()
                    .child(
                        icon("triangle-alert", theme::ICON_SM).text_color(rgb(theme::danger_fg())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::danger_fg()))
                            .child(e.clone()),
                    ),
            );
        }

        let reload_key = key.clone();
        body = body.child(
            row()
                .gap(px(theme::SPACE_SM))
                .flex_wrap()
                .child(
                    Button::new("relink-show")
                        .small()
                        .icon(icon("search", theme::ICON_SM))
                        .label(t.search_candidates)
                        .disabled(w.busy || w.stale || !self.service_available("library.saveContext"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let w = &mut this.save_relink;
                            w.list = !w.list;
                            w.page = 0;
                            w.candidate = None;
                            w.folder = None;
                            cx.notify()
                        })),
                )
                .when(w.stale || w.error.is_some(), |r| {
                    r.child(
                        Button::new("relink-reload")
                            .small()
                            .primary()
                            .icon(icon("refresh-cw", theme::ICON_SM))
                            .label(c.refresh)
                            .disabled(w.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_relink(reload_key.clone(), cx)
                            })),
                    )
                }),
        );

        if w.list {
            let query = w.search.trim().to_lowercase();
            let mut candidates: Vec<_> = self
                .bottle_entries
                .values()
                .flatten()
                .filter(|g| {
                    query.is_empty()
                        || g.title.to_lowercase().contains(&query)
                        || g.id.to_lowercase().contains(&query)
                        || g.container.to_lowercase().contains(&query)
                })
                .collect();
            candidates.sort_by_key(|g| {
                let current = i
                    .key
                    .as_ref()
                    .is_some_and(|k| k.container == g.container && k.entry == g.id);
                // Catalog identities are bottle-relative (steam:NNN) even
                // when the UI entry ID also contains the full bottle path.
                let steam = i
                    .work
                    .launch_steam_app_id
                    .as_deref()
                    .is_some_and(|id| g.identity.strip_prefix("steam:") == Some(id));
                let binding = i
                    .work
                    .bindings
                    .get("bangumi")
                    .is_some_and(|id| g.bangumi_subject_id.as_ref() == Some(id));
                (
                    !current,
                    !steam,
                    !binding,
                    g.title != i.work.title,
                    &g.title,
                    &g.container,
                    &g.id,
                )
            });
            let mut cand_list = col().gap(px(theme::SPACE_XS));
            if let Some(search_field) = &w.search_input {
                cand_list = cand_list.child(
                    Input::new(search_field)
                        .prefix(icon("search", theme::ICON_SM).text_color(rgb(theme::muted_color())))
                        .cleanable(true),
                );
            }
            for (idx, g) in candidates.iter().enumerate().skip(w.page * 15).take(15) {
                let key = g.id.clone();
                let bottle = g.container.clone();
                cand_list = cand_list.child(
                    row()
                        .id(("relink-item", idx))
                        .w_full()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(theme::hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.save_relink.busy {
                                return;
                            }
                            this.choose_relink(bottle.clone(), key.clone(), cx)
                        }))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(theme::SPACE_XXS))
                                .child(
                                    div()
                                        .typ(theme::TypeRole::BodyMedium)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme::text()))
                                        .truncate()
                                        .child(g.title.clone()),
                                )
                                .child(
                                    muted(format!("{} · {}", g.container, g.id))
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelMedium)
                                        .truncate(),
                                ),
                        ),
                );
            }
            cand_list = cand_list.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .justify_end()
                    .child(
                        Button::new("relink-prev")
                            .small()
                            .label("‹")
                            .disabled(w.page == 0 || w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.page = this.save_relink.page.saturating_sub(1);
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("relink-next")
                            .small()
                            .label("›")
                            .disabled((w.page + 1) * 15 >= candidates.len() || w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.page += 1;
                                cx.notify()
                            })),
                    ),
            );
            body = body.child(cand_list);
        }

        if let Some(target) = &w.candidate {
            body = body.child(
                col()
                    .gap(px(theme::SPACE_XS))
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
                                    .typ(theme::TypeRole::LabelLarge)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::warning_fg()))
                                    .child(t.choose_target),
                            ),
                    )
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::text()))
                            .child(format!(
                                "{} · {} · {}",
                                target.work.title, target.key.container, target.backend
                            )),
                    )
                    .child(muted(work_hint(&target.work)).typ(theme::TypeRole::LabelMedium))
                    .child(
                        div()
                            .typ_leading(theme::TypeRole::LabelMedium)
                            .text_color(rgb(theme::warning_fg()))
                            .child(t.target_hint),
                    )
                    .child(
                        div()
                            .typ_leading(theme::TypeRole::LabelMedium)
                            .text_color(rgb(theme::warning_fg()))
                            .child(t.moved_hint),
                    ),
            );
        }

        if i.key.is_some() {
            body = body.child(divider_line()).child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::subtext()))
                    .child(t.assign_folders),
            );
            for (n, loc) in set.locations.iter().enumerate() {
                let loc_id = loc.id.clone();
                let single_file = loc.single_file;
                let start = i.key.as_ref().unwrap().container.clone();
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(theme::SPACE_XXS))
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_XS))
                                        .items_center()
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::BodyMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme::text()))
                                                .child(loc.logical.label.clone()),
                                        )
                                        .child(pill_badge(
                                            format!(
                                                "{}/{}",
                                                loc.logical.root, loc.logical.relative
                                            ),
                                            theme::badge_bg(),
                                            theme::badge_text(),
                                            None,
                                        )),
                                )
                                .child(
                                    muted(
                                        loc.physical
                                            .as_ref()
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_else(|| c.unknown.into()),
                                    )
                                    .font_family("monospace")
                                    .typ(theme::TypeRole::LabelMedium)
                                    .truncate(),
                                ),
                        )
                        .child(
                            Button::new(("relink-folder", n))
                                .small()
                                .label(if single_file { s().saves.pin_file } else { t.change_folder })
                                .disabled(w.busy || w.stale || !self.service_available(if single_file { "system.choosePath" } else { "system.chooseFolders" }))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    let token = format!("save-relink-{}", uuid::Uuid::new_v4());
                                    this.save_relink.picker = Some((token.clone(), loc_id.clone()));
                                    if single_file { this.bridge.choose_path(&token, "file", Some(&start), None, &[]); } else { this.bridge.choose_folders(&token, &start); }
                                })),
                        ),
                );
            }
        }

        if let Some((id, path)) = &w.folder {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_SM))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .items_center()
                    .child(icon("folder", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("monospace")
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::accent_fg()))
                            .truncate()
                            .child(format!("{} → {}", set.locations.iter().find(|l| &l.id == id)
                            .map_or(c.unknown, |l| l.logical.label.as_str()), path.display())),
                    ),
            );
        }

        if w.folder.is_some() || w.candidate.is_some() {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .justify_end()
                    .child(
                        Button::new("relink-cancel")
                            .ghost()
                            .label(c.cancel)
                            .disabled(w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.folder = None;
                                this.save_relink.candidate = None;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("relink-confirm")
                            .primary()
                            .label(c.confirm)
                            .disabled(w.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.commit_relink(cx))),
                    ),
            );
        }

        section_card(t.relink, Some(t.relink_hint.into()), body).into_any_element()
    }
}
