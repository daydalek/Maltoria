//! Explicit remote copies only; no background traffic or startup credentials.
use crate::{
    controls::{col, muted, row, section_card},
    i18n::s,
    state::{PreviewSheet, WhiskyApp},
    theme,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    switch::Switch,
};
use gpui_kit::{prelude::*, *};
use maltoria_saves::remote::{Remote, RemoteGame, Version, device_id};
use std::{io, ops::Range, path::PathBuf};

const IMPORT_REVIEW_PAGE_SIZE: usize = 20;

#[derive(Clone)]
enum Destination {
    Folder(PathBuf),
    Dav {
        endpoint: String,
        credentials: Option<(String, String)>,
    },
}
impl Destination {
    fn open(&self, limited: bool) -> io::Result<Remote> {
        match self {
            Self::Folder(p) => Remote::folder(p),
            Self::Dav {
                endpoint,
                credentials,
            } => Remote::webdav(endpoint, credentials.clone(), limited.then_some(1 << 20)),
        }
    }
    fn label(&self) -> String {
        match self {
            Self::Folder(p) => p.display().to_string(),
            Self::Dav { endpoint, .. } => endpoint.clone(),
        }
    }
}
#[derive(Default)]
pub(crate) struct SaveRemote {
    destination: Option<Destination>,
    form: Option<[Entity<InputState>; 3]>,
    limited: bool,
    busy: bool,
    notice: Option<Notice>,
    history: Vec<Version>,
    page: usize,
    preview: Option<ImportReview>,
    pending: Option<(Vec<String>, Option<String>)>,
}
struct ImportReview {
    version: Version,
    games: Vec<RemoteGame>,
    page: usize,
}
fn review_range(total: usize, page: usize) -> Range<usize> {
    let last_page = total.saturating_sub(1) / IMPORT_REVIEW_PAGE_SIZE;
    let start = page.min(last_page) * IMPORT_REVIEW_PAGE_SIZE;
    start..start.saturating_add(IMPORT_REVIEW_PAGE_SIZE).min(total)
}
enum Notice {
    Failure,
    Imported,
    Published(Version),
    Empty,
}
fn label_version(v: &Version) -> String {
    let when = chrono::DateTime::from_timestamp_millis(v.created_ms).map_or_else(
        || s().common.unknown.to_owned(),
        |d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    );
    format!("{} · {} · {}", when, &v.device[..8], &v.digest[..12])
}
enum Job {
    Publish(Vec<String>, Option<String>),
    List,
    Preview(Version),
    Retrieve(Version),
}
enum Answer {
    Published(Version),
    History(Vec<Version>),
    Preview(Version, Vec<RemoteGame>),
    Imported,
}
impl WhiskyApp {
    // Closing, navigating away, and the explicit Forget action end the UI
    // credential session. A previously confirmed background transfer may finish,
    // but its completion cannot repopulate a dismissed form or session.
    pub(crate) fn leave_remote_panel(&mut self) {
        if self.save_remote.form.is_some()
            || matches!(self.save_remote.destination, Some(Destination::Dav { .. }))
        {
            self.save_remote = SaveRemote {
                busy: self.save_remote.busy,
                ..Default::default()
            };
        }
    }
    pub(crate) fn select_save_remote_directory(
        &mut self,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.save_remote.busy || !matches!(self.preview.sheet, Some(PreviewSheet::GlobalSaves)) {
            return;
        }
        if let [p] = paths.as_slice() {
            self.save_remote = SaveRemote {
                destination: Some(Destination::Folder(p.into())),
                ..Default::default()
            };
            cx.notify();
        }
    }
    fn edit_remote_dav(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_remote.busy {
            return;
        }
        let t = &s().save_remote;
        let form = [
            (t.endpoint_hint, false),
            (t.username_hint, false),
            (t.password_hint, true),
        ]
        .map(|(hint, masked)| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint).masked(masked))
        });
        self.save_remote = SaveRemote {
            form: Some(form),
            ..Default::default()
        };
        cx.notify()
    }
    fn accept_remote_dav(&mut self, cx: &mut Context<Self>) {
        // Take the entire editor, including its undo history. An invalid URL may
        // itself contain a password, so do not retain it on validation failure.
        let Some(form) = self.save_remote.form.take() else {
            return;
        };
        let [endpoint, user, password] = form.each_ref().map(|f| f.read(cx).value().to_string());
        let creds = if user.is_empty() && password.is_empty() {
            None
        } else {
            Some((user, password))
        };
        let dst = Destination::Dav {
            endpoint: endpoint.trim().to_owned(),
            credentials: creds,
        };
        if dst.open(false).is_err() {
            self.save_remote.notice = Some(Notice::Failure)
        } else {
            self.save_remote = SaveRemote {
                destination: Some(dst),
                ..Default::default()
            };
        }
        cx.notify();
    }
    fn import_reviewed_remote(&mut self, version: &Version, cx: &mut Context<Self>) {
        if self
            .save_remote
            .preview
            .as_ref()
            .is_some_and(|review| &review.version == version && !review.games.is_empty())
        {
            self.run_remote(Job::Retrieve(version.clone()), cx);
        }
    }
    fn run_remote(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.save_remote.busy {
            return;
        }
        let Some(dst) = self.save_remote.destination.clone() else {
            return;
        };
        self.save_remote.busy = true;
        self.save_remote.notice = None;
        self.save_remote.pending = None;
        self.save_remote.preview = None;
        let limited = self.save_remote.limited;
        let task = cx.background_executor().spawn(async move {
            let remote = dst.open(limited)?;
            Ok::<_, io::Error>(match job {
                Job::Publish(ids, batch) => {
                    let repo = crate::saves::store()?;
                    let device = device_id(&repo)?;
                    Answer::Published(match batch {
                        Some(b) => remote.publish_batch(&repo, &device, &b)?,
                        None => remote.publish(&repo, &device, &ids)?,
                    })
                }
                Job::List => Answer::History(remote.versions()?),
                Job::Preview(v) => {
                    let g = remote.inspect(&v)?;
                    Answer::Preview(v, g)
                }
                Job::Retrieve(v) => {
                    remote.retrieve(&crate::saves::store()?, &v)?;
                    Answer::Imported
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            let _ = this.update(cx, |this, cx| {
                let r = &mut this.save_remote;
                r.busy = false;
                if r.destination.is_none() {
                    cx.notify();
                    return;
                }
                match answer {
                    Err(_) => r.notice = Some(Notice::Failure),
                    Ok(Answer::Published(v)) => {
                        r.notice = Some(Notice::Published(v));
                        r.history.clear();
                        r.preview = None;
                        r.page = 0
                    }
                    Ok(Answer::History(h)) => {
                        if h.is_empty() {
                            r.notice = Some(Notice::Empty)
                        }
                        r.history = h;
                        r.preview = None;
                        r.page = 0
                    }
                    Ok(Answer::Preview(version, games)) => {
                        r.preview = Some(ImportReview {
                            version,
                            games,
                            page: 0,
                        })
                    }
                    Ok(Answer::Imported) => {
                        r.notice = Some(Notice::Imported);
                        if matches!(this.preview.sheet, Some(PreviewSheet::GlobalSaves)) {
                            this.refresh_global_saves(cx);
                        }
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub(crate) fn save_remote_controls(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().save_remote;
        let c = &s().common;
        let r = &self.save_remote;
        let mut b = col().gap(px(theme::SPACE_MD)).child(muted(t.privacy_hint));
        let choices = row()
            .flex_wrap()
            .gap(px(theme::SPACE_SM))
            .child(
                Button::new("remote-folder")
                    .label(t.folder_button)
                    .disabled(r.busy || !self.service_available("system.chooseFolders"))
                    .on_click(cx.listener(|this, _, _, _| {
                        this.bridge.choose_folders("maltoria-save-remote-v1", "")
                    })),
            )
            .child(
                Button::new("remote-dav")
                    .label(t.dav_button)
                    .disabled(r.busy)
                    .on_click(cx.listener(|this, _, w, cx| this.edit_remote_dav(w, cx))),
            )
            .when(r.form.is_some() || r.destination.is_some(), |d| {
                d.child(
                    Button::new("remote-disconnect")
                        .label(t.forget_button)
                        .disabled(r.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_remote = SaveRemote::default();
                            cx.notify()
                        })),
                )
            });
        b = b.child(choices);
        if let Some(form) = &r.form {
            for f in form {
                b = b.child(Input::new(f));
            }
            b = b.child(
                Button::new("remote-dav-accept")
                    .label(c.apply)
                    .on_click(cx.listener(|this, _, _, cx| this.accept_remote_dav(cx))),
            );
        }
        if let Some(dst) = &r.destination {
            b = b.child(muted(dst.label()));
            if matches!(dst, Destination::Dav { .. }) {
                b = b.child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(muted(t.limit_hint))
                        .child(
                            Switch::new("remote-limit")
                                .checked(r.limited)
                                .disabled(r.busy)
                                .on_change(cx.listener(|this, v, _, cx| {
                                    this.save_remote.limited = *v;
                                    cx.notify()
                                })),
                        ),
                );
            }
            let batch = self
                .global_saves
                .selected_batch
                .as_ref()
                .map(|b| b.id.clone());
            let ids = if let Some(b) = &self.global_saves.selected_batch {
                b.items
                    .iter()
                    .filter_map(|i| i.snapshot_id.clone())
                    .collect()
            } else {
                self.global_saves.selected_snapshots()
            };
            let current_pending = r
                .pending
                .as_ref()
                .is_some_and(|(s, b)| *s == ids && *b == batch);
            b = b.child(
                row()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("remote-publish")
                            .label(t.prepare_button)
                            .disabled(r.busy || ids.is_empty())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_remote.pending = Some((ids.clone(), batch.clone()));
                                this.save_remote.preview = None;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("remote-list")
                            .label(t.list_button)
                            .disabled(r.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.run_remote(Job::List, cx))),
                    ),
            );
            if let Some((ids, batch)) = &r.pending
                && current_pending
            {
                let selected = ids.clone();
                let batch = batch.clone();
                b = b
                    .child(muted(t.upload_count(&selected.len().to_string())))
                    .child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                Button::new("remote-confirm")
                                    .primary()
                                    .label(t.publish_button)
                                    .disabled(r.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_remote(
                                            Job::Publish(selected.clone(), batch.clone()),
                                            cx,
                                        )
                                    })),
                            )
                            .child(Button::new("remote-cancel").label(c.cancel).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.save_remote.pending = None;
                                    cx.notify()
                                }),
                            )),
                    );
            }
            for (i, v) in r.history.iter().enumerate().skip(r.page * 10).take(10) {
                let v = v.clone();
                b = b.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .items_center()
                        .child(muted(label_version(&v)))
                        .child(
                            Button::new(("remote-version", i))
                                .small()
                                .label(c.details)
                                .disabled(r.busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_remote(Job::Preview(v.clone()), cx)
                                })),
                        ),
                );
            }
            if r.history.len() > 10 {
                b = b.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            Button::new("remote-prev")
                                .label(c.previous_page)
                                .disabled(r.busy || r.page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_remote.page = this.save_remote.page.saturating_sub(1);
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new("remote-next")
                                .label(c.next_page)
                                .disabled(r.busy || (r.page + 1) * 10 >= r.history.len())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_remote.page += 1;
                                    cx.notify()
                                })),
                        ),
                );
            }
            if let Some(review) = &r.preview {
                let total = review.games.len();
                let shown = review_range(total, review.page);
                b = b
                    .child(muted(label_version(&review.version)))
                    .child(muted(t.import_count(total)));
                if total > IMPORT_REVIEW_PAGE_SIZE {
                    b = b.child(muted(t.import_page(shown.start + 1, shown.end, total)));
                }
                for g in &review.games[shown.clone()] {
                    let time = chrono::DateTime::from_timestamp_millis(g.created_ms).map_or_else(
                        || c.unknown.to_owned(),
                        |x| {
                            x.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M")
                                .to_string()
                        },
                    );
                    b = b.child(muted(format!("{} · {time}", g.title)));
                }
                if total > IMPORT_REVIEW_PAGE_SIZE {
                    b = b.child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                Button::new("remote-review-prev")
                                    .label(c.previous_page)
                                    .disabled(r.busy || shown.start == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(review) = &mut this.save_remote.preview {
                                            review.page = review.page.saturating_sub(1);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("remote-review-next")
                                    .label(c.next_page)
                                    .disabled(r.busy || shown.end == total)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(review) = &mut this.save_remote.preview {
                                            if review_range(review.games.len(), review.page).end
                                                < review.games.len()
                                            {
                                                review.page += 1;
                                                cx.notify();
                                            }
                                        }
                                    })),
                            ),
                    );
                }
                let version = review.version.clone();
                b = b.child(
                    Button::new("remote-fetch")
                        .label(t.fetch_button(total))
                        .disabled(r.busy || total == 0)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.import_reviewed_remote(&version, cx)
                        })),
                );
            }
        }
        if r.busy {
            b = b.child(muted(c.processing));
        }
        if let Some(n) = &r.notice {
            b = b.child(muted(match n {
                Notice::Failure => t.failed_hint.to_owned(),
                Notice::Imported => t.imported_hint.to_owned(),
                Notice::Published(v) => t.published_hint(&v.digest[..16]),
                Notice::Empty => t.empty_hint.to_owned(),
            }));
        }
        section_card(t.title, None, b).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Job, Notice, review_range};
    use crate::state::{PreviewSheet, WhiskyApp};

    #[test]
    fn remote_review_pagination_covers_all_versions() {
        assert_eq!(review_range(0, 0), 0..0);
        assert_eq!(review_range(20, 0), 0..20);
        assert_eq!(review_range(21, 1), 20..21);
        assert_eq!(review_range(41, usize::MAX), 40..41);
        let actual: Vec<_> = (0..3).flat_map(|p| review_range(41, p)).collect();
        assert_eq!(actual, (0..41).collect::<Vec<_>>());
    }

    // Drive the sheet handlers with a disconnected bridge. No HTTP request,
    // game scan or repository open is needed to configure or list a destination.
    #[gpui_kit::test]
    fn folder_selection_and_listing_are_explicit_and_read_only(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let win = cx.add_window(|window, cx| {
            WhiskyApp::new_with_bridge(
                window,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-remote-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let selected = vec![dir.to_string_lossy().into_owned()];
        win.update(cx, |this, _, cx| {
            this.preview.sheet = None;
            this.select_save_remote_directory(selected.clone(), cx);
            assert!(
                this.save_remote.destination.is_none(),
                "stale chooser outside the sheet"
            );
            this.preview.sheet = Some(PreviewSheet::GlobalSaves);
            this.select_save_remote_directory(selected.clone(), cx);
            assert!(this.save_remote.destination.is_some());
            assert!(!this.save_remote.busy);
            let _ = this.save_remote_controls(cx);
            this.run_remote(Job::List, cx);
            assert!(this.save_remote.busy);
        })
        .unwrap();
        cx.run_until_parked();
        win.update(cx, |this, window, cx| {
            assert!(!this.save_remote.busy);
            assert!(matches!(this.save_remote.notice, Some(Notice::Empty)));
            this.edit_remote_dav(window, cx);
            assert!(this.save_remote.destination.is_none());
            this.accept_remote_dav(cx);
            assert!(this.save_remote.destination.is_none());
            assert!(matches!(this.save_remote.notice, Some(Notice::Failure)));
            assert!(
                this.save_remote.form.is_none(),
                "invalid forms should not retain input history"
            );
            this.edit_remote_dav(window, cx);
            for (input, value) in this.save_remote.form.as_ref().unwrap().iter().zip([
                "https://example.invalid/chosen/",
                "test-user",
                "synthetic-password",
            ]) {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            this.accept_remote_dav(cx);
            assert!(this.save_remote.destination.is_some());
            assert!(this.save_remote.form.is_none());
            this.preview_dismiss(cx);
            assert!(this.save_remote.destination.is_none());
            assert!(this.save_remote.form.is_none());
        })
        .unwrap();
        // remove_dir, not remove_dir_all: fails if "browse" created even a namespace.
        std::fs::remove_dir(dir).unwrap();
    }
}
