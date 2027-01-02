//! An explicitly opened, device-local picker. Picking fills the current field;
//! only the normal submit action is allowed to hand one password to the decoder.
use super::*;
use crate::archive_password_vault::{self as vault, Entry};
use archive_install::managed::SessionSecret;
use gpui_kit::component::switch::Switch;
use std::collections::BTreeMap;

#[derive(Default)]
enum Entries {
    #[default]
    Initial,
    Closed,
    Loading(Uuid),
    Ready(Vec<Entry>),
    Unavailable,
}

#[derive(Default)]
pub(super) struct Picker {
    entries: Entries,
    confirm_forget: Option<Uuid>,
    remember: bool,
    pub(super) search: Option<Entity<InputState>>,
    picked: Option<Uuid>,
    selected_groups: BTreeMap<usize, Uuid>,
    // Never store another copy of a secret while waiting. The decoder owns it.
    opt_ins: BTreeMap<usize, String>,
    pub(super) save_failed: bool,
}

impl Picker {
    pub(super) fn showing_entries(&self) -> bool {
        matches!(self.entries, Entries::Ready(_))
    }

    fn fill(
        &mut self,
        id: Uuid,
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Entries::Ready(entries) = &self.entries else {
            return false;
        };
        if password_input::is_composing(field, window, cx) {
            return false;
        }
        let Some(entry) = entries
            .iter()
            .find(|e| e.id == id && self.search.as_ref().is_none_or(|q| e.matches_label(q.read(cx).value().as_ref())))
        else {
            return false;
        };
        field.update(cx, |s, cx| {
            s.set_value(entry.password().to_owned(), window, cx)
        });
        self.entries = Entries::Closed;
        self.search = None;
        self.picked = Some(id);
        self.confirm_forget = None;
        true
    }

    pub(super) fn set_remember(&mut self, consent: bool) {
        self.remember = consent;
    }

    pub(super) fn submit(&mut self, group: usize, name: &str) {
        if let Some(id) = self.picked.take() { self.selected_groups.insert(group, id); }
        if self.remember {
            self.opt_ins.insert(group, name.to_owned());
        } else {
            self.opt_ins.remove(&group);
        }
        self.entries = Entries::Initial;
        self.search = None;
        self.confirm_forget = None;
    }

    pub(super) fn discard_rejected(&mut self, group: usize) {
        self.opt_ins.remove(&group);
        self.selected_groups.remove(&group);
    }
}

/// This runs only after every selected group has passed the decoder and staging
/// checks and the caller has rechecked ownership/generation. Saving is optional:
/// a failure here never blocks installing an already verified game.
pub(super) fn save_verified(
    view: &mut ArchiveView,
    mut verified: BTreeMap<usize, SessionSecret>,
    cx: &mut Context<WhiskyApp>,
) {
    let opt_ins = std::mem::take(&mut view.passwords.picker.opt_ins);
    let picked = std::mem::take(&mut view.passwords.picker.selected_groups);
    let game = view.key.clone();
    verified.retain(|group, _| opt_ins.contains_key(group) || picked.contains_key(group));
    if verified.is_empty() { return; }
    let id = view.id;
    let task = cx.background_executor().spawn(async move {
        let mut failed = false;
        for (group, secret) in verified {
            let label = opt_ins.get(&group);
            failed |= vault::record_use(&game, label.map_or("", String::as_str),
                secret.validated_text(), picked.get(&group).copied(), label.is_some()).is_err();
        }
        failed
    });
    cx.spawn(async move |this, cx| {
        let failed = task.await;
        let _ = this.update(cx, |this, cx| {
            if let Some(v) = this.cloud_archive_view.as_mut().filter(|v| v.id == id) {
                v.passwords.picker.save_failed = failed;
                cx.notify();
            }
        });
    })
    .detach();
}

impl WhiskyApp {
    /// A deletion in Settings also invalidates outstanding load tickets here.
    /// Keep the password the user already typed and any explicit save consent.
    pub(crate) fn invalidate_archive_password_picker(&mut self) {
        if let Some(v) = self.cloud_archive_view.as_mut() {
            v.passwords.picker.entries = Entries::Closed;
            v.passwords.picker.confirm_forget = None;
        }
    }

    fn password_prompt_view(&mut self, field: &Entity<InputState>) -> Option<&mut ArchiveView> {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return None;
        }
        self.cloud_archive_view.as_mut().filter(|v| {
            !v.busy() && v.passwords.waiting.is_some() && v.passwords.field.as_ref() == Some(field)
        })
    }

    pub(super) fn preload_archive_passwords(
        &mut self,
        field: Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        if self
            .password_prompt_view(&field)
            .is_some_and(|v| matches!(v.passwords.picker.entries, Entries::Initial))
        {
            self.fetch_archive_passwords(field, None, cx);
        }
    }

    fn fetch_archive_passwords(
        &mut self,
        field: Entity<InputState>,
        forget: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.password_prompt_view(&field) else {
            return;
        };
        let picker = &mut v.passwords.picker;
        if matches!(picker.entries, Entries::Loading(_)) {
            return;
        }
        if let Some(id) = forget {
            if picker.confirm_forget != Some(id)
                || !matches!(&picker.entries, Entries::Ready(entries) if entries.iter().any(|e| e.id == id))
            {
                return;
            }
        }
        let ticket = Uuid::new_v4();
        picker.entries = Entries::Loading(ticket);
        picker.confirm_forget = None;
        let task = cx.background_executor().spawn(async move {
            if let Some(id) = forget {
                vault::forget(id)?;
            }
            vault::load()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(v) = this.password_prompt_view(&field)
                    && matches!(v.passwords.picker.entries, Entries::Loading(got) if got == ticket)
                {
                    v.passwords.picker.entries = match result {
                        Ok(entries) => Entries::Ready(entries),
                        Err(_) => Entries::Unavailable,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn fill_archive_password(
        &mut self,
        id: Uuid,
        field: &Entity<InputState>,
        submit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.password_prompt_view(field) else {
            return;
        };
        let filled = v.passwords.picker.fill(id, field, window, cx);
        if filled && submit {
            password_input::submit(self, field, window, cx);
            return;
        }
        cx.notify();
    }

    pub(super) fn archive_password_controls(
        &self,
        v: &ArchiveView,
        field: &Entity<InputState>,
        prefix: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = &s().cloud_archive;
        let picker = &v.passwords.picker;
        let remember_field = field.clone();
        let mut card = col().gap(px(theme::SPACE_XS)).child(
            row()
                .justify_between()
                .items_center()
                .child(muted(t.vault_remember))
                .child(
                    Switch::new("archive-password-remember")
                        .checked(picker.remember)
                        .on_change(cx.listener(move |this, on, _, cx| {
                            if let Some(v) = this.password_prompt_view(&remember_field) {
                                v.passwords.picker.set_remember(*on);
                                cx.notify();
                            }
                        })),
                ),
        );
        let opener = field.clone();
        match &picker.entries {
            Entries::Initial | Entries::Closed | Entries::Unavailable => {
                if matches!(picker.entries, Entries::Unavailable) {
                    card = card.child(muted(t.vault_unavailable));
                }
                card.child(
                    Button::new("archive-saved-passwords")
                        .small()
                        .ghost()
                        .label(t.vault_open)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fetch_archive_passwords(opener.clone(), None, cx)
                        })),
                )
            }
            Entries::Loading(_) => card.child(muted(s().common.loading)),
            Entries::Ready(entries) => {
                card = card.child(
                    row()
                        .justify_between()
                        .items_center()
                        .child(muted(t.vault_open))
                        .child(
                            Button::new("archive-passwords-close")
                                .small()
                                .ghost()
                                .label(s().common.close)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(v) = this.password_prompt_view(&opener) {
                                        v.passwords.picker.entries = Entries::Closed;
                                        v.passwords.picker.confirm_forget = None;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
                // A marked IME composition is not a prefix. Do not show stale
                // suggestions or use a composed syllable until it is committed.
                let Some(prefix) = prefix else {
                    return card;
                };
                let search = picker.search.as_ref();
                let query = search.map(|f| f.read(cx).value().to_string()).unwrap_or_default();
                if let Some(search) = search {
                    card = card.child(Input::new(search).id("archive-password-label-search"));
                }
                let mut matches: Vec<_> = entries.iter().enumerate()
                    .filter(|(_, e)| e.matches_label(&query)).collect();
                // Stable sort keeps the vault's verified-use recency for ties.
                matches.sort_by_key(|(_, e)| (!e.used_for(&v.key), !e.matches_prefix(prefix)));
                let mut list = col().gap(px(theme::SPACE_XS));
                let mut found = false;
                for (i, e) in matches {
                    found = true;
                    let id = e.id;
                    let select = field.clone();
                    let extract = field.clone();
                    let remove = field.clone();
                    let mut line = row()
                        .items_center()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            Button::new(("archive-password-choice", i))
                                .small()
                                .ghost()
                                .label(t.vault_candidate(&e.label))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.fill_archive_password(id, &select, false, w, cx)
                                })),
                        )
                        .child(
                            Button::new(("archive-password-use", i))
                                .small()
                                .primary()
                                .label(t.managed_prepare)
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.fill_archive_password(id, &extract, true, w, cx)
                                })),
                        );
                    if picker.confirm_forget == Some(id) {
                        let cancel = field.clone();
                        line = line
                            .child(
                                Button::new(("archive-password-cancel-delete", i))
                                    .small()
                                    .ghost()
                                    .label(s().common.cancel)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(v) = this.password_prompt_view(&cancel) {
                                            v.passwords.picker.confirm_forget = None;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("archive-password-confirm-delete", i))
                                    .small()
                                    .danger()
                                    .label(s().common.delete)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.fetch_archive_passwords(remove.clone(), Some(id), cx)
                                    })),
                            );
                    } else {
                        line = line.child(
                            Button::new(("archive-password-forget", i))
                                .small()
                                .ghost()
                                .label(t.vault_forget)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(v) = this.password_prompt_view(&remove) {
                                        v.passwords.picker.confirm_forget = Some(id);
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    list = list.child(line);
                }
                if !found {
                    if entries.is_empty() { return card.child(muted(t.vault_empty)); }
                    card = card.child(muted(t.vault_no_match));
                    if let Some(search) = search.cloned() {
                        card = card.child(Button::new("archive-password-show-all")
                            .small().outline().label(t.vault_show_all)
                            .on_click(cx.listener(move |_, _, w, cx| {
                                search.update(cx, |f, cx| f.set_value("", w, cx));
                                cx.notify();
                            })));
                    }
                    return card;
                }
                card.child(
                    div()
                        .id("archive-password-list")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .child(list),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Entries, Entry, Picker, password_input, test_app_window};
    use gpui_kit::{EntityInputHandler, TestAppContext};

    #[gpui_kit::test]
    fn archive_password_picker_only_fills_one_explicitly_selected_match(cx: &mut TestAppContext) {
        let w = test_app_window(cx);
        w.update(cx, |_, window, cx| {
            let field = password_input::new_field(window, cx);
            let chosen = Entry::fixture("游戏乙", "夏日Ｂ  ");
            let other = Entry::fixture("游戏甲", "夏日Ａ");
            let chosen_id = chosen.id;
            let mut picker = Picker {
                entries: Entries::Ready(vec![other, chosen]),
                ..Picker::default()
            };
            // A stale click while composing cannot replace a live candidate.
            field.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "xia", None, window, cx)
            });
            picker.fill(chosen_id, &field, window, cx);
            assert!(password_input::is_composing(&field, window, cx) && picker.showing_entries());
            field.update(cx, |input, cx| {
                input.replace_text_in_range(None, "冬", window, cx)
            });
            // Label search is its own buffer. Clearing an unmatched query
            // reveals the entries without changing the user's password.
            let search = password_input::new_field(window, cx);
            search.update(cx, |f, cx| f.set_value("no matching label", window, cx));
            picker.search = Some(search.clone());
            assert!(!picker.fill(chosen_id, &field, window, cx));
            search.update(cx, |f, cx| f.set_value("", window, cx));
            // Typing the wrong password does not disqualify a manual selection.
            assert!(field.read(cx).value().as_ref() == "冬" && picker.showing_entries());
            picker.fill(chosen_id, &field, window, cx);
            assert!(field.read(cx).value().as_ref() == "夏日Ｂ  ");
            assert!(field.read(cx).presentation().is_masked());
            assert!(!picker.showing_entries() && picker.opt_ins.is_empty());
        })
        .unwrap();
    }

    #[test]
    fn archive_password_remember_is_explicit_per_group_and_forgets_rejections() {
        let mut picker = Picker::default();
        picker.submit(0, "first");
        assert!(picker.opt_ins.is_empty());
        picker.remember = true;
        picker.submit(0, "first");
        assert_eq!(picker.opt_ins.get(&0).map(String::as_str), Some("first"));
        picker.submit(1, "second");
        assert_eq!(picker.opt_ins.len(), 2);
        picker.discard_rejected(0);
        assert_eq!(picker.opt_ins.len(), 1);
        assert_eq!(picker.opt_ins.get(&1).map(String::as_str), Some("second"));
        picker.discard_rejected(1);
        assert!(picker.opt_ins.is_empty());
    }
}
