//! Cloud account management without a save transfer, archive Picker or launch.
use crate::{
    cloud_archive::{
        google_drive::GoogleArchiveConsent,
        onedrive::{OneDriveArchiveAuthorization, OneDriveArchivePicker},
    },
    cloud_preferences::{CloudPreference, CloudPreferences},
    controls::{
        AlertBanner, CalloutTone, SyncPillTone, SyncStatusPill, col, divider_line, muted, row,
        section_card,
    },
    google_byoc::DesktopClient,
    i18n::s,
    state::{SettingsSection, WhiskyApp},
    theme,
    views::google_setup::{GoogleSurface, GoogleUse},
};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        spinner::Spinner,
        switch::Switch,
    },
    prelude::*,
    *,
};
use maltoria_saves::remote::cloud::{
    Authorization, CancelAuthorization, Provider, Registration,
    persist::{self, ConnectionInfo, Role},
};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

const ROLES: [Role; 4] = [
    Role::GoogleSaves,
    Role::GoogleArchives,
    Role::OneDriveSaves,
    Role::OneDriveArchives,
];

#[derive(Default)]
pub(crate) struct CloudAccounts {
    pub(super) archive_passwords: super::archive_password_settings::ArchivePasswordSettings,
    prefs: Option<CloudPreferences>,
    pref_pending: bool,
    load: Option<Uuid>,
    rows: Option<[LocalStatus; 4]>,
    operation: Option<(Role, Uuid, Stop)>,
    notice: Option<&'static str>,
    extraction_cleanup_busy: bool,
    extraction_cleanup_notice: Option<String>,
}

#[derive(Clone)]
enum Stop {
    Pending,
    Save(CancelAuthorization),
    Archive(Arc<AtomicBool>),
}
impl Stop {
    fn cancel(self) {
        match self {
            Self::Pending => (),
            Self::Save(cancel) => cancel.cancel(),
            Self::Archive(cancel) => cancel.store(true, Ordering::Release),
        }
    }
}

enum LocalStatus {
    Disconnected,
    Connected(ConnectionInfo),
    Cleanup,
    Unavailable,
}

enum Consent {
    Save(Authorization),
    Google(GoogleArchiveConsent),
    One(OneDriveArchiveAuthorization),
}
impl Consent {
    fn prepare(role: Role, google: Option<DesktopClient>, remember: bool) -> io::Result<Self> {
        let sign = &s().save_remote;
        let archives = &s().cloud_archive;
        match role {
            Role::GoogleSaves | Role::OneDriveSaves => {
                let registration = if role == Role::GoogleSaves {
                    google.ok_or(io::ErrorKind::NotFound)?.save_registration()
                } else {
                    Registration::configured(Provider::OneDrive)?
                };
                Ok(Self::Save(registration.start_with_policy(
                    sign.cloud_callback_received,
                    sign.cloud_sign_in_failed,
                    remember,
                )?))
            }
            Role::GoogleArchives => Ok(Self::Google(
                google
                    .ok_or(io::ErrorKind::NotFound)?
                    .archive_picker()
                    .start_sign_in(None, remember)?,
            )),
            Role::OneDriveArchives => Ok(Self::One(
                OneDriveArchivePicker::configured()?.start_with_policy(
                    archives.auth_received,
                    archives.failed,
                    remember,
                )?,
            )),
        }
    }

    fn url(&self) -> &str {
        match self {
            Self::Save(auth) => auth.url(),
            Self::Google(auth) => auth.url().as_str(),
            Self::One(auth) => auth.url(),
        }
    }

    fn complete(self, flag: Arc<AtomicBool>) -> io::Result<Option<maltoria_saves::remote::cloud::Session>> {
        match self {
            Self::Save(auth) => auth.complete().map(Some),
            Self::Google(auth) => auth.finish(&flag).map(|_| None),
            Self::One(auth) => auth.finish(&flag).map(|_| None),
        }
    }
}

impl WhiskyApp {
    pub(crate) fn cloud_accounts_open(&self) -> bool {
        self.settings
            && (self.settings_section == SettingsSection::Cloud
                || (self.inline_settings_active() && !self.translation_page.active))
    }

    pub(crate) fn close_cloud_accounts(&mut self) {
        self.reset_archive_password_settings();
        if let Some((_, _, stop)) = self.cloud_accounts.operation.take() {
            stop.cancel();
        }
        self.cloud_accounts.load = None;
        self.cloud_accounts.rows = None;
        self.dismiss_google_setup_settings();
    }

    pub(crate) fn cloud_pref_pending(&self) -> bool {
        self.cloud_accounts.pref_pending
    }

    pub(crate) fn ensure_cloud_preferences(&mut self, cx: &mut Context<Self>) {
        if self.cloud_accounts.prefs.is_none() && !self.cloud_pref_pending() {
            self.refresh_cloud_accounts(cx);
        }
    }
    pub(crate) fn cloud_login_preference(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().cloud_accounts;
        let motion = self.motion_enabled(cx);
        let confirming_off = self.is_inline_confirming("cloud-remember-login-off");
        col()
            .gap(px(theme::SPACE_SM))
            .child(self.cloud_preference(true, cx))
            .when(confirming_off, |d| {
                d.child(
                    AlertBanner::new("cloud-remember-off-confirm", CalloutTone::Warning, t.remember_hint)
                        .compact(true)
                        .motion(motion)
                        .action(
                            Button::new("cloud-remember-off-proceed")
                                .small()
                                .danger()
                                .label(t.disconnect)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.take_inline_confirm("cloud-remember-login-off", cx) {
                                        this.write_cloud_preferences(true, cx);
                                    }
                                })),
                        )
                        .action(
                            Button::new("cloud-remember-off-cancel")
                                .small()
                                .ghost()
                                .label(s().common.cancel)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_inline_confirm(cx);
                                })),
                        ),
                )
            })
            .when_some(self.cloud_accounts.notice, |d, message| {
                d.child(
                    AlertBanner::new("cloud-accounts-notice", CalloutTone::Warning, message)
                        .compact(true)
                        .motion(motion),
                )
            })
            .into_any_element()
    }

    fn cloud_preference(&self, login: bool, cx: &Context<Self>) -> AnyElement {
        let t = &s().cloud_accounts;
        let (id, title, description, checked) = if login {
            (
                "remember-cloud",
                t.remember,
                t.remember_hint,
                self.cloud_accounts.prefs.unwrap_or_default().remember_login,
            )
        } else {
            (
                "resume-cloud",
                t.resume,
                t.resume_hint,
                self.cloud_accounts
                    .prefs
                    .unwrap_or_default()
                    .resume_downloads_on_startup,
            )
        };
        let busy_login = self.cloud_accounts.operation.is_some()
            || self.save_login_active()
            || self.archive_login_active();
        let disabled =
            self.cloud_pref_pending() || self.cloud_accounts.prefs.is_none() || busy_login;
        let has_connected = self.cloud_accounts.rows.as_ref().is_some_and(|rows| {
            rows.iter()
                .any(|row| matches!(row, LocalStatus::Connected(_)))
        });
        row()
            .items_center()
            .gap(px(theme::SPACE_XL))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(title)
                    .child(muted(description).line_height(relative(1.35)))
                    .when(busy_login, |c| c.child(muted(s().common.processing))),
            )
            .child(
                Switch::new(id)
                    .accessibility_label(title)
                    .checked(checked)
                    .disabled(disabled)
                    .on_change(cx.listener(move |this, _, _, cx| {
                        if login && checked && has_connected {
                            this.begin_inline_confirm("cloud-remember-login-off", cx);
                        } else {
                            this.cancel_inline_confirm(cx);
                            this.write_cloud_preferences(login, cx);
                        }
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn refresh_cloud_accounts(&mut self, cx: &mut Context<Self>) {
        if self.cloud_accounts.load.is_some() {
            return;
        }
        if self.demo {
            self.cloud_accounts.prefs = Some(CloudPreferences::default());
            self.cloud_accounts.rows = Some(ROLES.map(|_| LocalStatus::Disconnected));
            return;
        }
        let id = Uuid::new_v4();
        self.cloud_accounts.load = Some(id);
        let task = smol::unblock(|| {
            let prefs = CloudPreferences::load();
            let rows = ROLES.map(|role| match persist::status(role) {
                Ok(None) => LocalStatus::Disconnected,
                Ok(Some(info)) if info.remembered && !prefs.remember_login => LocalStatus::Cleanup,
                Ok(Some(info)) => LocalStatus::Connected(info),
                Err(err) if persist::cleanup_pending(&err) => LocalStatus::Cleanup,
                Err(_) => LocalStatus::Unavailable,
            });
            (prefs, rows)
        });
        cx.spawn(async move |this, cx| {
            let (prefs, rows) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.cloud_accounts.load != Some(id) {
                    return;
                }
                this.cloud_accounts.load = None;
                if !this.cloud_pref_pending() {
                    this.cloud_accounts.prefs = Some(prefs);
                }
                this.cloud_accounts.rows = Some(rows);
                cx.notify();
            });
        })
        .detach();
    }

    fn write_cloud_preferences(&mut self, login: bool, cx: &mut Context<Self>) {
        if self.demo
            || self.cloud_pref_pending()
            || self.cloud_accounts.operation.is_some()
            || self.save_login_active()
            || self.archive_login_active()
        {
            return;
        }
        let Some(displayed) = self.cloud_accounts.prefs else {
            return;
        };
        let (key, desired) = if login {
            (CloudPreference::RememberLogin, !displayed.remember_login)
        } else {
            (
                CloudPreference::ResumeDownloads,
                !displayed.resume_downloads_on_startup,
            )
        };
        self.cloud_accounts.pref_pending = true;
        self.cloud_accounts.notice = None;
        let task = smol::unblock(move || {
            let edit = key
                .edit()
                .map_err(|_| s().cloud_accounts.preference_failed)?;
            let previous = edit.value();
            // Enable only after legacy remembered grants are erased or
            // durably fenced. A crash on the previous OFF action cannot
            // otherwise resurrect a still-saved account.
            fn remove_saved_grants(preserve: bool) -> (bool, bool) {
                ROLES.into_iter().map(|role| if preserve {
                    persist::erase_saved_only(role)
                } else { persist::forget(role) }).fold(
                    (false, false),
                    |(pending, unfenced), result| match result {
                        Ok(()) => (pending, unfenced),
                        Err(err) => (true, unfenced || !persist::cleanup_pending(&err)),
                    },
                )
            }
            let cleanup = if login && desired && !previous {
                let (pending, unfenced) = remove_saved_grants(true);
                if unfenced {
                    return Err(s().cloud_accounts.cleanup_pending);
                }
                pending
            } else {
                false
            };
            edit.write(desired)
                .map_err(|_| s().cloud_accounts.preference_failed)?;
            // OFF is committed before attempting to remove the old copies;
            // provider restores enforce OFF even if cleanup never runs.
            let pending = cleanup || (login && !desired && remove_saved_grants(false).0);
            Ok((CloudPreferences::load(), pending))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud_accounts.pref_pending = false;
                match result {
                    Ok((value, cleanup)) => {
                        this.cloud_accounts.prefs = Some(value);
                        if login && !desired {
                            for role in ROLES { this.clear_cloud_role(role, cx); }
                        }
                        if !value.resume_downloads_on_startup {
                            this.disable_archive_startup();
                        }
                        if cleanup {
                            this.cloud_accounts.notice = Some(s().cloud_accounts.cleanup_pending);
                        }
                    }
                    Err(message) => this.cloud_accounts.notice = Some(message),
                }
                if login {this.check_sync_on_startup(cx);}
                this.cloud_accounts.load = None;
                this.refresh_cloud_accounts(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn cloud_action_available(&self) -> bool {
        !self.demo
            && self.cloud_accounts_open()
            && !self.cloud_pref_pending()
            && self.cloud_accounts.operation.is_none()
            && !self.save_login_active()
            && !self.archive_login_active()
    }

    pub(crate) fn start_cloud_account(
        &mut self,
        role: Role,
        google: Option<DesktopClient>,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud_action_available() || self.offline() {
            return;
        }
        let id = Uuid::new_v4();
        self.cloud_accounts.operation = Some((role, id, Stop::Pending));
        self.cloud_accounts.notice = None;
        let prepare = smol::unblock(move || {
            Consent::prepare(role, google, CloudPreferences::load().remember_login)
        });
        cx.spawn(async move |this, cx| {
            let prepared = prepare.await;
            let task = this
                .update(cx, |this, cx| {
                    if !this.accepts_cloud_account(id) || !this.cloud_accounts_open() {
                        return None;
                    }
                    let Ok(consent) = prepared else {
                        this.cloud_accounts.operation = None;
                        this.cloud_accounts.notice = Some(s().cloud_accounts.sign_in_failed);
                        cx.notify();
                        return None;
                    };
                    let flag = Arc::new(AtomicBool::new(false));
                    let stop = match &consent {
                        Consent::Save(auth) => Stop::Save(auth.cancellation()),
                        _ => Stop::Archive(flag.clone()),
                    };
                    this.cloud_accounts.operation = Some((role, id, stop));
                    cx.open_url(consent.url());
                    cx.notify();
                    Some(smol::unblock(move || consent.complete(flag)))
                })
                .ok()
                .flatten();
            let Some(task) = task else {
                return;
            };
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.accepts_cloud_account(id) {
                    return;
                }
                if result.is_ok() {
                    this.clear_cloud_role(role, cx);
                }
                if let Ok(Some(session)) = &result {
                    this.discover_cloud_saves(session.clone(), cx);
                }
                let notice = result.err().map(|e| if matches!(role, Role::GoogleSaves | Role::GoogleArchives) {
                    super::google_setup::google_auth_hint(&e)
                } else { s().cloud_accounts.sign_in_failed });
                this.finish_cloud_account(notice, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn accepts_cloud_account(&self, id: Uuid) -> bool {
        self.cloud_accounts
            .operation
            .as_ref()
            .is_some_and(|(_, expected, _)| *expected == id)
    }

    fn cancel_cloud_account_operation(&mut self, cx: &mut Context<Self>) {
        if let Some((_, _, stop)) = self.cloud_accounts.operation.take() {
            stop.cancel();
            self.cloud_accounts.notice = None;
            cx.notify();
        }
    }

    fn finish_cloud_account(&mut self, notice: Option<&'static str>, cx: &mut Context<Self>) {
        self.cloud_accounts.operation = None;
        self.cloud_accounts.notice = notice;
        self.cloud_accounts.load = None;
        self.check_sync_on_startup(cx);
        self.refresh_cloud_accounts(cx);
        cx.notify();
    }

    fn disconnect_cloud_account(&mut self, role: Role, cx: &mut Context<Self>) {
        if !self.cloud_action_available() {
            return;
        }
        self.clear_cloud_role(role, cx);
        let id = Uuid::new_v4();
        self.cloud_accounts.operation = Some((role, id, Stop::Pending));
        let task = smol::unblock(move || persist::forget(role));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.accepts_cloud_account(id) {
                    return;
                }
                let notice = result.err().map(|err| {
                    if persist::cleanup_pending(&err) {
                        s().cloud_accounts.cleanup_pending
                    } else {
                        s().cloud_accounts.disconnect_failed
                    }
                });
                this.finish_cloud_account(notice, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn extraction_sweep_busy(&self) -> bool {
        self.cloud_accounts.extraction_cleanup_busy
    }

    fn clean_leftover_extractions(&mut self, cx: &mut Context<Self>) {
        if self.demo || self.cloud_accounts.extraction_cleanup_busy {
            return;
        }
        let (active, has_active) = self.active_extraction_workspaces();
        if has_active {
            self.cloud_accounts.extraction_cleanup_notice = Some(s().cloud_library.busy.to_owned());
            cx.notify();
            return;
        }
        self.cloud_accounts.extraction_cleanup_busy = true;
        self.cloud_accounts.extraction_cleanup_notice = None;
        let task = smol::unblock(move || crate::views::cloud_archive::sweep_extractions(active));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud_accounts.extraction_cleanup_busy = false;
                let t = &s().cloud_accounts;
                this.cloud_accounts.extraction_cleanup_notice = Some(match result {
                    Ok(report) if report.pending_managed != 0 => t.extraction_cleanup_unverified.to_owned(),
                    Ok(report) if report.removed_dirs == 0 && report.removed_files == 0 => {
                        t.extraction_cleanup_empty.to_owned()
                    }
                    Ok(report) => {
                        let count = (report.removed_dirs + report.removed_files).to_string();
                        let size = crate::translation::format_bytes_human(report.freed_bytes);
                        t.extraction_cleanup_done(&count, &size)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => s().cloud_library.busy.to_owned(),
                    Err(_) => t.extraction_cleanup_failed.to_owned(),
                });
                this.advance_archive_startup(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cloud_accounts_section(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.cloud_accounts.rows.is_none() {
            self.refresh_cloud_accounts(cx);
        }
        let t = &s().cloud_accounts;
        let cleanup_busy = self.cloud_accounts.extraction_cleanup_busy;
        let mut content = vec![
            section_card(
                t.title,
                Some(t.hint.into()),
                col()
                    .gap(px(theme::SPACE_LG))
                    .child(self.cloud_login_preference(cx))
                    .child(divider_line())
                    .child(self.cloud_preference(false, cx))
                    .child(divider_line())
                    .child(
                        col()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(theme::SPACE_XL))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(theme::SPACE_XS))
                                            .child(t.clean_extractions)
                                            .child(
                                                muted(t.clean_extractions_hint)
                                                    .line_height(relative(1.35)),
                                            ),
                                    )
                                    .when(cleanup_busy, |r| r.child(Spinner::new()))
                                    .child(
                                        Button::new("clean-leftover-extractions")
                                            .icon(crate::controls::icon("trash-2", theme::ICON_SM))
                                            .label(t.clean_extractions_button)
                                            .disabled(self.demo || cleanup_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clean_leftover_extractions(cx)
                                            })),
                                    ),
                            )
                            .when_some(
                                self.cloud_accounts.extraction_cleanup_notice.clone(),
                                |c, msg| c.child(muted(msg)),
                            ),
                    )
                    .child(divider_line())
                    .child(self.google_setup_button(GoogleUse::SettingsConfigure,
                        self.cloud_accounts.operation.is_some() || self.cloud_pref_pending(), cx))
                    .child(
                        Button::new("reload-cloud-accounts")
                            .ghost()
                            .label(t.refresh)
                            .disabled(
                                self.cloud_accounts.load.is_some()
                                    || self.cloud_accounts.operation.is_some(),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_cloud_accounts(cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element(),
        ];
        if let Some(card) = self.save_handoff_card(cx) {
            content.insert(0, card);
        }
        if let Some(card) = self.google_setup_card(GoogleSurface::Settings, cx) {
            content.push(card);
        }
        if let Some(rows) = &self.cloud_accounts.rows {
            for (offset, provider) in [(0, "Google Drive"), (2, "OneDrive")] {
                content.push(
                    section_card(
                        provider,
                        None,
                        col()
                            .gap(px(theme::SPACE_MD))
                            .child(self.cloud_account_row(offset, &rows[offset], cx))
                            .child(divider_line())
                            .child(self.cloud_account_row(offset + 1, &rows[offset + 1], cx)),
                    )
                    .into_any_element(),
                );
            }
        } else {
            content.push(Spinner::new().into_any_element());
        }
        content.push(self.archive_password_settings_card(cx));
        content
    }

    fn cloud_account_row(
        &self,
        index: usize,
        state: &LocalStatus,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = &s().cloud_accounts;
        let role = ROLES[index];
        let label = if index % 2 == 0 { t.saves } else { t.archives };
        let role_hint = match index {
            0 => Some(s().google_setup.save_hint),
            1 => Some(s().google_setup.archive_hint),
            3 => Some(s().cloud_archive.onedrive_scope),
            _ => None,
        };
        let (status, pill_tone, name, connect, disconnect) = match state {
            LocalStatus::Disconnected => (
                t.not_connected,
                SyncPillTone::Unconfigured,
                None,
                Some(t.connect),
                false,
            ),
            LocalStatus::Connected(info) => (
                if info.remembered {
                    t.remembered
                } else {
                    t.session_only
                },
                if info.remembered {
                    SyncPillTone::Synced
                } else {
                    SyncPillTone::LocalOnly
                },
                Some(info.account.clone()),
                Some(t.switch_account),
                true,
            ),
            LocalStatus::Cleanup => (t.cleanup_pending, SyncPillTone::Attention, None, None, true),
            LocalStatus::Unavailable => (
                t.store_unavailable,
                SyncPillTone::Error,
                None,
                Some(t.connect),
                true,
            ),
        };
        let allow = self.cloud_action_available();
        let offline = self.offline();
        let pending = self
            .cloud_accounts
            .operation
            .as_ref()
            .is_some_and(|(active, _, _)| *active == role);
        let motion = self.motion_enabled(cx);
        let effective_tone = if pending {
            SyncPillTone::Syncing
        } else if offline && matches!(state, LocalStatus::Disconnected) {
            SyncPillTone::Offline
        } else {
            pill_tone
        };
        let disabled_reason = if offline {
            Some(s().settings.offline_mode)
        } else if !allow && !pending {
            Some(s().common.processing)
        } else {
            None
        };
        row()
            .items_center()
            .flex_wrap()
            .gap(px(theme::SPACE_MD))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(
                        row()
                            .items_center()
                            .flex_wrap()
                            .gap(px(theme::SPACE_SM))
                            .child(label)
                            .child(
                                SyncStatusPill::new(("cloud-account-pill", index), effective_tone, status)
                                    .motion(motion),
                            ),
                    )
                    .when_some(name.clone(), |body, account| {
                        body.child(div().truncate().child(account))
                    })
                    .when_some(role_hint, |body, hint| {
                        body.child(muted(hint).line_height(relative(1.3)))
                    })
                    .when_some(disabled_reason, |body, reason| {
                        body.child(muted(reason))
                    }),
            )
            .when(pending, |body| {
                body.child(Spinner::new()).child(
                    Button::new(("cancel-cloud-auth", index))
                        .ghost()
                        .label(s().common.cancel)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_cloud_account_operation(cx)
                        })),
                )
            })
            .when_some(name.filter(|_| index % 2 == 0), |body, account| {
                body.child(Button::new(("discover-cloud-saves", index))
                    .label(s().save_remote.handoff_title)
                    .disabled(!allow || offline)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        let provider = if index == 0 { Provider::GoogleDrive } else { Provider::OneDrive };
                        app.check_save_account(provider, account.clone(), cx);
                    })))
            })
            .when_some(connect, |body, text| {
                body.child(
                    Button::new(("connect-cloud", index))
                        .label(text)
                        .disabled(!allow || offline)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if index < 2 {
                                this.connect_google_from(
                                    GoogleUse::Settings {
                                        archives: index == 1,
                                    },
                                    cx,
                                );
                            } else {
                                this.start_cloud_account(role, None, cx);
                            }
                        })),
                )
            })
            .when(disconnect, |body| {
                body.child(
                    Button::new(("disconnect-cloud", index))
                        .ghost()
                        .label(if matches!(state, LocalStatus::Cleanup) {
                            t.retry_disconnect
                        } else {
                            t.disconnect
                        })
                        .disabled(!allow)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.disconnect_cloud_account(role, cx)
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(all(test, feature = "visual-test", target_os = "linux"))]
impl WhiskyApp {
    pub(crate) fn capture_cloud_accounts_fixture(&mut self, connected: bool) {
        self.settings = true;
        self.settings_section = SettingsSection::Cloud;
        self.cloud_accounts = CloudAccounts {
            prefs: Some(CloudPreferences {
                remember_login: connected,
                resume_downloads_on_startup: connected,
                ..Default::default()
            }),
            rows: Some(std::array::from_fn(|index| match (connected, index) {
                (true, 0 | 3) => LocalStatus::Connected(ConnectionInfo {
                    account: format!("Fixture account {}", index + 1),
                    client: "synthetic-client".into(),
                    remembered: index == 0,
                }),
                _ => LocalStatus::Disconnected,
            })),
            ..Default::default()
        };
    }
}
