//! Reassociating a moved installation only edits local ownership hints. It
//! never writes game files and never derives a writable path from an archive.
use crate::{
    controls::{col, muted, row},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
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
    page: usize,
    candidate: Option<CatalogEntry>,
    folder: Option<(String, PathBuf)>,
    picker: Option<(String, String)>,
    error: Option<String>,
    generation: u64,
    busy: bool,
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
    fn load_relink(&mut self, set: String, cx: &mut Context<Self>) {
        let generation = self.save_relink.generation.wrapping_add(1);
        self.save_relink = RelinkState {
            set: set.clone(),
            busy: true,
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
            let result = rx.recv().await.ok();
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
        if w.busy || self.global_saves.checked_sets() != vec![w.set.clone()] {
            return;
        }
        let Some(before) = w.original.clone() else {
            return;
        };
        let set = w.set.clone();
        let candidate = w.candidate.take();
        let folder = w.folder.take();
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
                let live = rx.recv().await.ok();
                if live.is_none() || live != candidate {
                    return Err(io::Error::other("installation changed; select it again"));
                }
            }
            let repo = maltoria_saves::Repository::open(root?)?;
            let _guard = repo.lock()?;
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
            })
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.save_relink.generation != generation {
                    return;
                }
                this.save_relink.busy = false;
                match result {
                    Ok(()) => {
                        this.show_notice(s().save_identity.links_saved, cx);
                        this.load_relink(next, cx);
                        this.refresh_global_saves(cx);
                    }
                    Err(e) => this.save_relink.error = Some(crate::saves::describe_error(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn save_relink_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &s().save_identity;
        let c = &s().common;
        let keys = self.global_saves.checked_sets();
        let [key] = keys.as_slice() else {
            return muted(t.choose_single).into_any_element();
        };
        let mut body = col().gap(px(theme::SPACE_SM));
        let w = &self.save_relink;
        if &w.set != key || w.original.is_none() {
            let key = key.clone();
            body = body.child(
                Button::new("relink-load")
                    .small()
                    .label(t.relink)
                    .disabled(w.busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.load_relink(key.clone(), cx))),
            );
            if w.set == keys[0]
                && let Some(e) = &w.error
            {
                body = body.child(muted(e.clone()))
            }
            return body.into_any_element();
        }
        let i = w.original.as_ref().unwrap();
        let Some(set) = i.sets.iter().find(|v| v.id == *key) else {
            return body.into_any_element();
        };
        body = body.child(muted(t.relink_hint)).child(muted(format!(
            "{} · {} · {} · {} · {}",
            i.work.title,
            i.container_name,
            set.backend,
            set.account.as_deref().unwrap_or("—"),
            i.id
        )));
        body = body.child(muted(work_hint(&i.work)));
        if let Some(e) = &w.error {
            body = body.child(muted(e.clone()))
        }
        if let Some(k) = &i.key {
            body = body.child(muted(format!("{} · {}", k.container, k.entry)))
        }
        body = body.child(
            Button::new("relink-show")
                .small()
                .label(t.search_candidates)
                .disabled(w.busy || !self.service_available("library.saveContext"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let w = &mut this.save_relink;
                    w.list = !w.list;
                    w.page = 0;
                    w.candidate = None;
                    w.folder = None;
                    cx.notify()
                })),
        );
        if w.list {
            let mut candidates: Vec<_> = self.bottle_entries.values().flatten().collect();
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
            for (idx, g) in candidates.iter().enumerate().skip(w.page * 15).take(15) {
                let key = g.id.clone();
                let bottle = g.container.clone();
                body = body.child(
                    Button::new(("relink-item", idx))
                        .small()
                        .label(format!("{} · {} · {}", g.title, bottle, key))
                        .disabled(w.busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_relink(bottle.clone(), key.clone(), cx)
                        })),
                );
            }
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("relink-prev")
                            .label("‹")
                            .disabled(w.page == 0 || w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.page = this.save_relink.page.saturating_sub(1);
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("relink-next")
                            .label("›")
                            .disabled((w.page + 1) * 15 >= candidates.len() || w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.page += 1;
                                cx.notify()
                            })),
                    ),
            );
        }
        if let Some(target) = &w.candidate {
            body = body
                .child(muted(t.choose_target))
                .child(muted(format!(
                    "{} · {} · {} · {}",
                    target.work.title, target.key.container, target.key.entry, target.backend
                )))
                .child(muted(work_hint(&target.work)))
                .child(muted(t.target_hint))
                .child(muted(t.moved_hint));
        }
        if i.key.is_some() {
            body = body.child(muted(t.assign_folders));
            for (n, loc) in set.locations.iter().enumerate() {
                let loc_id = loc.id.clone();
                let start = i.key.as_ref().unwrap().container.clone();
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(muted(format!(
                            "{} · {} / {} → {}",
                            loc.logical.label,
                            loc.logical.root,
                            loc.logical.relative,
                            loc.physical
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| c.unknown.into())
                        )))
                        .child(
                            Button::new(("relink-folder", n))
                                .small()
                                .label(t.change_folder)
                                .disabled(w.busy || !self.service_available("system.chooseFolders"))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    let token = format!("save-relink-{}", uuid::Uuid::new_v4());
                                    this.save_relink.picker = Some((token.clone(), loc_id.clone()));
                                    this.bridge.choose_folders(&token, &start);
                                })),
                        ),
                );
            }
        }
        if let Some((id, path)) = &w.folder {
            body = body.child(muted(format!("{} → {}", id, path.display())))
        }
        if w.folder.is_some() || w.candidate.is_some() {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("relink-confirm")
                            .primary()
                            .label(c.confirm)
                            .disabled(w.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.commit_relink(cx))),
                    )
                    .child(
                        Button::new("relink-cancel")
                            .label(c.cancel)
                            .disabled(w.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_relink.folder = None;
                                this.save_relink.candidate = None;
                                cx.notify()
                            })),
                    ),
            );
        }
        body.into_any_element()
    }
}
