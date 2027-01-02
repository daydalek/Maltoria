//! Explicit, metadata-only management of passwords remembered on this device.
//! The settings view does not keep, display, copy or submit any passwords.
use crate::{
    archive_password_vault as vault,
    controls::{col, divider_line, muted, row, section_card},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::{
    component::{
        Disableable,
        button::{Button, ButtonVariants},
        spinner::Spinner,
    },
    prelude::*,
    *,
};
use std::io;
use uuid::Uuid;

struct SavedPassword {
    id: Uuid,
    label: String,
}

fn load_labels() -> io::Result<Vec<SavedPassword>> {
    Ok(vault::load()?
        .into_iter()
        .map(|e| SavedPassword {
            id: e.id,
            label: e.label.clone(),
        })
        .collect())
}

#[derive(Default)]
enum Entries {
    #[default]
    Closed,
    Loading(Uuid),
    Ready(Vec<SavedPassword>),
    Unavailable,
}

#[derive(Default)]
pub(crate) struct ArchivePasswordSettings {
    entries: Entries,
    confirm: Option<Uuid>,
}

impl ArchivePasswordSettings {
    pub(crate) fn close(&mut self) {
        *self = Self::default();
    }

    fn contains(&self, id: Uuid) -> bool {
        matches!(&self.entries, Entries::Ready(entries) if entries.iter().any(|e| e.id == id))
    }

    fn begin(&mut self, forget: Option<Uuid>) -> Option<Uuid> {
        if matches!(&self.entries, Entries::Loading(_))
            || forget.is_some_and(|id| self.confirm != Some(id) || !self.contains(id))
        {
            return None;
        }
        let ticket = Uuid::new_v4();
        self.entries = Entries::Loading(ticket);
        self.confirm = None;
        Some(ticket)
    }

    fn complete(&mut self, ticket: Uuid, result: io::Result<Vec<SavedPassword>>) -> bool {
        if !matches!(self.entries, Entries::Loading(current) if current == ticket) {
            return false;
        }
        self.entries = match result {
            Ok(rows) => Entries::Ready(rows),
            Err(_) => Entries::Unavailable,
        };
        true
    }
}

impl WhiskyApp {
    pub(crate) fn reset_archive_password_settings(&mut self) {
        self.cloud_accounts.archive_passwords.close();
    }

    fn manage_archive_passwords(&mut self, forget: Option<Uuid>, cx: &mut Context<Self>) {
        if !self.cloud_accounts_open() || self.demo {
            return;
        }
        let Some(ticket) = self.cloud_accounts.archive_passwords.begin(forget) else {
            return;
        };
        let task = smol::unblock(move || {
            if let Some(id) = forget {
                if let Err(error) = vault::forget(id) {
                    return (false, Err(error));
                }
            }
            (forget.is_some(), load_labels())
        });
        cx.spawn(async move |this, cx| {
            let (forgotten, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                if forgotten {
                    this.invalidate_archive_password_picker();
                    cx.notify();
                }
                if !this.cloud_accounts_open() {
                    this.reset_archive_password_settings();
                } else if this
                    .cloud_accounts
                    .archive_passwords
                    .complete(ticket, result)
                {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn archive_password_settings_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.demo && matches!(self.cloud_accounts.archive_passwords.entries, Entries::Closed) {
            self.manage_archive_passwords(None, cx);
        }
        let t = &s().archive_password_settings;
        let p = &s().cloud_archive;
        let manager = &self.cloud_accounts.archive_passwords;
        let mut body = col().gap(px(theme::SPACE_MD));
        match &manager.entries {
            Entries::Closed | Entries::Unavailable => {
                if matches!(manager.entries, Entries::Unavailable) {
                    body = body.child(muted(t.unavailable));
                }
                body = body.child(
                    row().child(
                        Button::new("archive-password-settings-open")
                            .label(t.manage)
                            .disabled(self.demo)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.manage_archive_passwords(None, cx);
                            })),
                    ),
                );
            }
            Entries::Loading(_) => {
                body = body.child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_MD))
                        .child(Spinner::new())
                        .child(muted(s().common.loading)),
                );
            }
            Entries::Ready(entries) => {
                body = body.child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_MD))
                        .justify_end()
                        .child(
                            Button::new("archive-password-settings-refresh")
                                .ghost()
                                .label(s().common.refresh)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.manage_archive_passwords(None, cx);
                                })),
                        )
                        .child(
                            Button::new("archive-password-settings-close")
                                .ghost()
                                .label(s().common.close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reset_archive_password_settings();
                                    cx.notify();
                                })),
                        ),
                );
                if entries.is_empty() {
                    body = body.child(muted(p.vault_empty));
                }
                for entry in entries {
                    let id = entry.id;
                    let confirming = manager.confirm == Some(id);
                    let mut item = col().gap(px(theme::SPACE_SM)).child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_LG))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(p.vault_candidate(&entry.label)),
                            )
                            .when(!confirming, |r| {
                                r.child(
                                    Button::new(format!("settings-archive-password-forget:{id}"))
                                        .ghost()
                                        .label(p.vault_forget)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let manager =
                                                &mut this.cloud_accounts.archive_passwords;
                                            if manager.contains(id) {
                                                manager.confirm = Some(id);
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    );
                    if confirming {
                        item = item.child(muted(t.confirm_forget)).child(
                            row()
                                .gap(px(theme::SPACE_MD))
                                .justify_end()
                                .child(
                                    Button::new(format!("settings-archive-password-cancel:{id}"))
                                        .ghost()
                                        .label(s().common.cancel)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.cloud_accounts.archive_passwords.confirm
                                                == Some(id)
                                            {
                                                this.cloud_accounts.archive_passwords.confirm =
                                                    None;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(format!("settings-archive-password-confirm:{id}"))
                                        .danger()
                                        .label(p.vault_forget)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.manage_archive_passwords(Some(id), cx);
                                        })),
                                ),
                        );
                    }
                    body = body.child(divider_line()).child(item);
                }
            }
        }
        section_card(t.title, Some(t.hint.into()), body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ArchivePasswordSettings, Entries, SavedPassword};
    use uuid::Uuid;

    #[test]
    fn archive_password_settings_require_confirmation_and_ignore_stale_results() {
        let id = Uuid::new_v4();
        let mut manager = ArchivePasswordSettings::default();
        let load = manager.begin(None).unwrap();
        assert!(manager.complete(
            load,
            Ok(vec![SavedPassword {
                id,
                label: "测试作品".into(),
            }])
        ));
        assert!(manager.begin(Some(id)).is_none());
        manager.confirm = Some(id);
        assert!(manager.begin(Some(Uuid::new_v4())).is_none());
        let delete = manager.begin(Some(id)).unwrap();
        assert!(manager.begin(None).is_none());
        assert!(!manager.complete(load, Ok(Vec::new())));
        manager.close();
        let reopened = manager.begin(None).unwrap();
        assert!(!manager.complete(delete, Ok(Vec::new())));
        assert!(manager.complete(reopened, Ok(Vec::new())));
        assert!(matches!(manager.entries, Entries::Ready(rows) if rows.is_empty()));
    }
}
