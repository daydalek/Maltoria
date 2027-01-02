//! The last destination that worked, kept on this device without credentials.
use super::*;
use super::sync::setup;
use maltoria_saves::remote::cloud::persist;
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
    GoogleDrive { account: Option<String> },
    OneDrive { account: Option<String> },
    Webdav {
        endpoint: String,
        username: Option<String>,
        limited: bool,
    },
}

impl Remembered {
    pub(super) fn target_id(&self) -> io::Result<String> {
        use sha2::{Digest, Sha256};
        let mut binding = self.clone();
        // Throttling affects the transfer, not the storage namespace.
        if let Self::Webdav { limited, .. } = &mut binding {
            *limited = false;
        }
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&binding)?)))
    }

    /// A first sign-in enables continuation on a fresh device. Connecting
    /// another account never redirects an existing automatic backup.
    pub(crate) fn first_login(session: Session) -> io::Result<()> {
        let repo = crate::saves::store()?;
        let _guard = repo.lock()?;
        Self::of(&Destination::Cloud(session), false).save_if_unset(repo.root())
    }

    pub(super) fn of(destination: &Destination, limited: bool) -> Self {
        match destination {
            Destination::Folder(path) => Self::Folder { path: path.clone() },
            Destination::Cloud(session) => match session.provider() {
                Provider::GoogleDrive => Self::GoogleDrive { account: Some(session.account().into()) },
                Provider::OneDrive => Self::OneDrive { account: Some(session.account().into()) },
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
            Self::GoogleDrive { .. } => provider_label(Provider::GoogleDrive).into(),
            Self::OneDrive { .. } => provider_label(Provider::OneDrive).into(),
            Self::Webdav { endpoint, .. } => endpoint.clone(),
        }
    }
    pub(crate) fn load(root: &Path) -> Option<Self> {
        Self::try_load(root).ok().flatten()
    }
    pub(super) fn try_load(root: &Path) -> io::Result<Option<Self>> {
        read_json(&root.join(FILE), 64 << 10)
    }
    pub(super) fn provider(&self) -> Option<Provider> {
        match self {
            Self::GoogleDrive { .. } => Some(Provider::GoogleDrive),
            Self::OneDrive { .. } => Some(Provider::OneDrive),
            _ => None,
        }
    }
    /// Configuration and startup validate the same restartable target. An
    /// existing live cloud session is never treated as proof of persistence.
    pub(super) fn check_automatic(&self, offline: bool, consent: bool) -> io::Result<()> {
        match self {
            Self::Folder { path } => if path.is_dir() { Ok(()) } else { Err(setup::issue(setup::Issue::Target)) },
            Self::Webdav {username:None,..} => Ok(()),
            Self::Webdav {..} => Err(setup::issue(setup::Issue::Webdav)),
            _ => {
                if offline { return Err(setup::issue(setup::Issue::Offline)); }
                if !crate::cloud_preferences::CloudPreferences::load().remember_login && !consent {
                    return Err(setup::issue(setup::Issue::Consent));
                }
                let Destination::Cloud(session) = self.reconnect_with_policy(false,true)? else { unreachable!() };
                if !session.remembered() {
                    if !consent { return Err(persist::reauthorize()); }
                    session.remember_on_device()?;
                }
                if !session.remembered() { return Err(persist::reauthorize()); }
                Ok(())
            }
        }
    }

    pub(super) fn save_if_unset(&self, root: &Path) -> io::Result<()> {
        if !root.join(FILE).try_exists()? {
            self.save(root)?;
        }
        Ok(())
    }
    pub(super) fn reconnect(&self, offline: bool) -> io::Result<Destination> {
        self.reconnect_with_policy(offline, crate::cloud_preferences::CloudPreferences::load().remember_login)
    }
    fn reconnect_with_policy(&self, offline:bool, remember:bool) -> io::Result<Destination> {
        let missing = maltoria_saves::remote::cloud::persist::reauthorize;
        let (registration, account) = match self {
            Self::Folder { path } => return Ok(Destination::Folder(path.clone())),
            _ if offline => return Err(setup::issue(setup::Issue::Offline)),
            Self::GoogleDrive { account } => (
                crate::google_byoc::load().map_err(|_| io::Error::other(s().save_remote.credential_store_failed))?.ok_or_else(missing)?.save_registration(),
                account,
            ),
            Self::OneDrive { account } => (Registration::configured(Provider::OneDrive)?, account),
            Self::Webdav { endpoint, username: None, .. } => return Ok(Destination::Dav {
                endpoint: endpoint.clone(), credentials: None,
            }),
            Self::Webdav { .. } => return Err(missing()),
        };
        let account = account.as_deref().ok_or_else(missing)?;
        registration.restore(Some(account), remember)?.map(Destination::Cloud).ok_or_else(missing)
    }
    /// Never creates a repository just to remember where one was copied.
    pub(super) fn save(&self, root: &Path) -> io::Result<()> {
        if !root.join("header.json").is_file() {
            return Err(io::ErrorKind::NotFound.into());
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
    pub(crate) fn prefill_destination(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.global_saves.remembered().cloned() else { return };
        let offline = self.offline();
        let Some(plan) = self.global_saves.plan.clone() else { return };
        let task = cx.background_executor().spawn(async move { last.reconnect(offline) });
        cx.spawn(async move |this, cx| {
            let Ok(dst) = task.await else { return };
            let _ = this.update(cx, |this, cx| {
                let r = &mut this.save_remote;
                if !r.busy && r.form.is_none() && r.destination.is_none()
                    && this.global_saves.plan.as_ref().is_some_and(|p| Arc::ptr_eq(p, &plan))
                    && this.global_saves.remembered().is_some()
                {
                    r.limited = matches!(this.global_saves.remembered(), Some(Remembered::Webdav { limited: true, .. }));
                    r.destination = Some(dst);
                    cx.notify();
                }
            });
        }).detach();
    }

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
            Some(Remembered::GoogleDrive { .. }) => self.connect_save_cloud(Provider::GoogleDrive, cx),
            Some(Remembered::OneDrive { .. }) => self.connect_save_cloud(Provider::OneDrive, cx),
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
        let had_sync = self.save_sync.automatic || self.save_sync.restore_enabled();
        match self.global_store_root().and_then(|root| Remembered::forget(&root)) {
            Ok(()) => {
                self.save_handoff = None;
                self.global_saves.set_remembered(None);
                self.disable_handoff(cx);
                if had_sync {
                    self.show_warning_notice(s().save_remote.sync_paused_destination_forgot, cx);
                }
            }
            Err(e) => self.show_error_notice(crate::saves::describe_error(&e), cx),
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
    fn automatic_delivery_scope_tracks_accounts_and_folders_not_speed() {
        let dav = |limited| Remembered::Webdav {
            endpoint: "https://example.invalid/saves/".into(), username: None, limited,
        }.target_id().unwrap();
        assert_eq!(dav(true), dav(false));
        let drive = |name: &str| Remembered::GoogleDrive { account: Some(name.into()) }.target_id().unwrap();
        assert_ne!(drive("first"), drive("second"));
        let dir = |path: &str| Remembered::Folder { path: path.into() }.target_id().unwrap();
        assert_ne!(dir("/a"), dir("/b"));
    }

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
        assert_eq!(last.save(&root).unwrap_err().kind(),std::io::ErrorKind::NotFound);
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
