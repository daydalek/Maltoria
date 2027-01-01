//! The last destination that worked, kept on this device without credentials.
use super::*;
use crate::cloud_archive::{atomic_json, read_json};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "destination.json";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Remembered {
    Folder {
        path: PathBuf,
    },
    GoogleDrive,
    OneDrive,
    Webdav {
        endpoint: String,
        username: Option<String>,
        limited: bool,
    },
}

impl Remembered {
    pub(super) fn of(destination: &Destination, limited: bool) -> Self {
        match destination {
            Destination::Folder(path) => Self::Folder { path: path.clone() },
            Destination::Cloud(session) => match session.provider() {
                Provider::GoogleDrive => Self::GoogleDrive,
                Provider::OneDrive => Self::OneDrive,
            },
            Destination::Dav { endpoint, credentials } => Self::Webdav {
                endpoint: endpoint.clone(),
                username: credentials.as_ref().map(|(user, _)| user.clone()),
                limited,
            },
        }
    }
    pub(super) fn label(&self) -> String {
        match self {
            Self::Folder { path } => path.display().to_string(),
            Self::GoogleDrive => provider_label(Provider::GoogleDrive).into(),
            Self::OneDrive => provider_label(Provider::OneDrive).into(),
            Self::Webdav { endpoint, .. } => endpoint.clone(),
        }
    }
    pub(crate) fn load(root: &Path) -> Option<Self> {
        read_json(&root.join(FILE), 64 << 10).ok().flatten()
    }
    /// Never creates a repository just to remember where one was copied.
    pub(super) fn save(&self, root: &Path) -> io::Result<()> {
        if !root.join("header.json").is_file() {
            return Ok(());
        }
        atomic_json(&root.join(FILE), self)
    }
    fn forget(root: &Path) -> io::Result<()> {
        match std::fs::remove_file(root.join(FILE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

impl WhiskyApp {
    pub(super) fn use_remembered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_remote.busy || self.save_remote_in_flight.is_some() {
            return;
        }
        match self.global_saves.remembered().cloned() {
            None => {}
            Some(Remembered::Folder { path }) => {
                self.save_remote = SaveRemote {
                    destination: Some(Destination::Folder(path)),
                    ..Default::default()
                };
                cx.notify();
            }
            Some(Remembered::GoogleDrive) => self.connect_save_cloud(Provider::GoogleDrive, cx),
            Some(Remembered::OneDrive) => self.connect_save_cloud(Provider::OneDrive, cx),
            // The password was never stored, so this stops at the form.
            Some(Remembered::Webdav { endpoint, username, limited }) => {
                self.edit_remote_dav(window, cx);
                self.save_remote.limited = limited;
                if let Some([url, user, _]) = &self.save_remote.form {
                    url.update(cx, |s, cx| s.set_value(endpoint, window, cx));
                    user.update(cx, |s, cx| s.set_value(username.unwrap_or_default(), window, cx));
                }
            }
        }
    }
    pub(super) fn forget_remembered(&mut self, cx: &mut Context<Self>) {
        match self.global_store_root().and_then(|root| Remembered::forget(&root)) {
            Ok(()) => self.global_saves.set_remembered(None),
            Err(e) => self.show_notice(crate::saves::describe_error(&e), cx),
        }
        cx.notify();
    }
    pub(super) fn remembered_row(&self, disabled: bool, cx: &Context<Self>) -> Option<Div> {
        let r = &self.save_remote;
        if r.destination.is_some() || r.form.is_some() || r.sign_in.is_some() {
            return None;
        }
        let last = self.global_saves.remembered()?;
        let t = &s().save_remote;
        let offline = self.offline() && !matches!(last, Remembered::Folder { .. });
        Some(
            row()
                .items_center()
                .flex_wrap()
                .gap(px(theme::SPACE_SM))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .truncate()
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(theme::text()))
                        .child(t.last_destination(&last.label())),
                )
                .child(
                    Button::new("remote-forget-last")
                        .ghost()
                        .label(t.forget_button)
                        .disabled(disabled || self.global_saves.is_busy())
                        .on_click(cx.listener(|this, _, _, cx| this.forget_remembered(cx))),
                )
                .child(
                    Button::new("remote-use-last")
                        .primary()
                        .label(t.use_last)
                        .disabled(disabled || offline)
                        .on_click(cx.listener(|this, _, window, cx| this.use_remembered(window, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, Remembered};

    #[test]
    fn remembered_destination_never_contains_the_password() {
        let root = std::env::temp_dir().join(format!("maltoria-last-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let last = Remembered::of(
            &Destination::Dav {
                endpoint: "https://example.invalid/saves/".into(),
                credentials: Some(("reader".into(), "synthetic-secret".into())),
            },
            true,
        );
        last.save(&root).unwrap();
        assert!(Remembered::load(&root).is_none(), "no repository, nothing written");
        std::fs::write(root.join("header.json"), b"{}").unwrap();
        last.save(&root).unwrap();
        let text = std::fs::read_to_string(root.join(super::FILE)).unwrap();
        assert!(text.contains("reader") && !text.contains("synthetic-secret"));
        assert_eq!(Remembered::load(&root), Some(last));
        Remembered::forget(&root).unwrap();
        Remembered::forget(&root).unwrap();
        assert!(Remembered::load(&root).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
