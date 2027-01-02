//! The same one-time setup is reachable from both Google Drive entry points.
//! Configuration stays on this device; connecting each feature is a separate
//! consent flow. Never surface paths, OAuth parameters, or raw provider errors.
use crate::{
    controls::{
        AlertBanner, CalloutTone, GuidedStepper, StepState, StepperStep, col, muted, row,
        section_card,
    },
    google_byoc::{self, DesktopClient, Error},
    i18n::s,
    state::{PreviewSheet, WhiskyApp},
    theme,
};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        spinner::Spinner,
    },
    prelude::*,
    *,
};
use maltoria_saves::remote::cloud::GoogleAuthIssue;
use uuid::Uuid;

const PERSONAL: &str = "https://console.cloud.google.com/auth/overview/personal";
const DRIVE: &str = "https://console.cloud.google.com/apis/library/drive.googleapis.com";
const PICKER: &str = "https://console.cloud.google.com/apis/library/picker.googleapis.com";

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum GoogleUse {
    Saves,
    Archive { view: Uuid, fetch: bool },
    Settings { archives: bool },
    SettingsConfigure,
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum GoogleSurface {
    Saves,
    Settings,
    Archive(Uuid),
}

impl GoogleUse {
    fn surface(self) -> GoogleSurface {
        match self {
            Self::Saves => GoogleSurface::Saves,
            Self::Settings { .. } | Self::SettingsConfigure => GoogleSurface::Settings,
            Self::Archive { view, .. } => GoogleSurface::Archive(view),
        }
    }
    fn current(self, app: &WhiskyApp) -> bool {
        match self {
            Self::Saves => app.global_saves_open() && app.global_saves.remote_tab_active(),
            Self::Archive { view, .. } => {
                app.preview.sheet == Some(PreviewSheet::CloudArchive)
                    && app
                        .cloud_archive_view
                        .as_ref()
                        .is_some_and(|v| v.id == view)
            }
            Self::Settings { .. } | Self::SettingsConfigure => app.cloud_accounts_open(),
        }
    }
}
#[derive(Default)]
pub(crate) struct GoogleSetup {
    card: Option<SetupCard>,
    operation: Option<(GoogleUse, Uuid)>,
    writing: bool,
}
struct SetupCard {
    target: GoogleUse,
    configured: Option<bool>,
    corrupt: bool,
    error: Option<&'static str>,
    confirm_forget: bool,
}
impl SetupCard {
    fn new(target: GoogleUse) -> Self {
        Self {
            target,
            configured: None,
            corrupt: false,
            error: None,
            confirm_forget: false,
        }
    }
}
impl GoogleSetup {
    pub(crate) fn visible(&self) -> bool { self.card.is_some() }

    pub(crate) fn busy(&self) -> bool {
        self.operation.is_some()
    }
    fn accepts(&self, target: GoogleUse, id: Uuid) -> bool {
        self.operation == Some((target, id))
    }

    fn dismiss_matching(&mut self, pred: impl Fn(GoogleUse) -> bool) {
        if self.card.as_ref().is_some_and(|p| pred(p.target)) {
            self.card = None;
        }
        if !self.writing && self.operation.is_some_and(|(target, _)| pred(target)) {
            self.operation = None;
        }
    }

    fn dismiss(&mut self, surface: GoogleSurface) {
        self.dismiss_matching(|target| target.surface() == surface);
    }
}

fn setup_error(error: Error) -> &'static str {
    let t = &s().google_setup;
    match error {
        Error::InvalidFile => t.invalid_file,
        Error::InvalidClient => t.invalid_client,
        Error::StoreUnavailable => t.store_unavailable,
    }
}

pub(crate) fn google_auth_hint(error: &std::io::Error) -> &'static str {
    let t = &s().google_setup;
    match GoogleAuthIssue::from_io(error) {
        Some(GoogleAuthIssue::WrongAccount) => t.wrong_account,
        Some(GoogleAuthIssue::ApiDisabled) => t.api_disabled,
        Some(GoogleAuthIssue::Declined) => t.authorization_cancelled,
        None if error.kind() == std::io::ErrorKind::Interrupted => t.authorization_cancelled,
        None => t.authorization_failed,
    }
}

impl WhiskyApp {
    // The view can disappear while a native chooser or keyring call is pending.
    // Drop the card; completions may release the job but never reopen the sheet.
    pub(crate) fn dismiss_google_setup(&mut self, surface: GoogleSurface) {
        self.google_setup.dismiss(surface);
    }

    pub(crate) fn dismiss_google_setup_saves(&mut self) {
        self.google_setup.dismiss(GoogleSurface::Saves);
    }

    pub(crate) fn dismiss_google_setup_settings(&mut self) {
        self.google_setup.dismiss(GoogleSurface::Settings);
    }

    fn current_google_card(&mut self, target: GoogleUse) -> Option<&mut SetupCard> {
        if !target.current(self) {
            return None;
        }
        self.google_setup
            .card
            .as_mut()
            .filter(|p| p.target == target)
    }

    fn lookup_google_client(&mut self, target: GoogleUse, connect: bool, cx: &mut Context<Self>) {
        if self.google_setup.busy() || !target.current(self) {
            return;
        }
        let id = Uuid::new_v4();
        self.google_setup.operation = Some((target, id));
        if !connect {
            self.google_setup.card = Some(SetupCard::new(target));
        }
        let task = cx
            .background_executor()
            .spawn(async { google_byoc::load() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.google_setup.accepts(target, id) {
                    return;
                }
                this.google_setup.operation = None;
                if target.current(this) {
                    match (connect, result) {
                        (true, Ok(Some(client))) => {
                            this.dismiss_google_setup(target.surface());
                            this.use_google_client(target, client, cx);
                        }
                        (_, result) => {
                            if connect {
                                this.google_setup.card = Some(SetupCard::new(target));
                            }
                            if let Some(card) = this.current_google_card(target) {
                                match result {
                                    Ok(client) => card.configured = Some(client.is_some()),
                                    Err(e) => {
                                        card.corrupt = matches!(e, Error::InvalidClient);
                                        card.error = Some(setup_error(e));
                                    }
                                }
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn connect_google_from(&mut self, target: GoogleUse, cx: &mut Context<Self>) {
        self.lookup_google_client(target, true, cx);
    }

    fn use_google_client(
        &mut self,
        target: GoogleUse,
        client: DesktopClient,
        cx: &mut Context<Self>,
    ) {
        match target {
            GoogleUse::Saves => self.start_save_cloud(client.save_registration(), true, cx),
            GoogleUse::Archive { fetch, .. } => {
                self.start_google_archive(client.archive_picker(), fetch, cx)
            }
            GoogleUse::Settings { archives } => {
                use maltoria_saves::remote::cloud::persist::Role;
                let role = if archives { Role::GoogleArchives } else { Role::GoogleSaves };
                self.start_cloud_account(role, Some(client), cx);
            }
            GoogleUse::SettingsConfigure => {
                self.refresh_cloud_accounts(cx);
            }
        }
    }

    fn pick_google_json(&mut self, target: GoogleUse, cx: &mut Context<Self>) {
        if self.google_setup.busy() || self.current_google_card(target).is_none() {
            return;
        }
        let id = Uuid::new_v4();
        self.google_setup.operation = Some((target, id));
        let file = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(s().google_setup.import_json.into()),
        });
        cx.spawn(async move |this, cx| {
            let file = file.await;
            let _ = this.update(cx, |this, cx| {
                if !this.google_setup.accepts(target, id) {
                    return;
                }
                // The chooser may have returned after closing the setup card.
                if this.current_google_card(target).is_none() {
                    this.google_setup.operation = None;
                    cx.notify();
                    return;
                }
                match file {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        if let Some(path) = paths.into_iter().next() {
                            this.finish_google_setup(
                                target,
                                id,
                                false,
                                move || google_byoc::import_file(&path),
                                cx,
                            );
                        }
                    }
                    _ => {
                        this.google_setup.operation = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn forget_google_setup(&mut self, target: GoogleUse, cx: &mut Context<Self>) {
        if self.google_setup.busy()
            || !self.current_google_card(target).is_some_and(|p| {
                p.confirm_forget && (p.configured == Some(true) || p.corrupt)
            })
        {
            return;
        }
        let id = Uuid::new_v4();
        self.google_setup.operation = Some((target, id));
        self.finish_google_setup(target, id, true, google_byoc::forget, cx);
        cx.notify();
    }

    fn finish_google_setup(
        &mut self,
        target: GoogleUse,
        id: Uuid,
        forget: bool,
        work: impl FnOnce() -> Result<(), Error> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.google_setup.writing = true;
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.google_setup.accepts(target, id) {
                    return;
                }
                this.google_setup.operation = None;
                this.google_setup.writing = false;
                if result.is_ok() {
                    this.clear_google_save_session();
                    this.clear_google_archive_session(cx);
                    if this.cloud_accounts_open() {
                        this.refresh_cloud_accounts(cx);
                    }
                }
                if let Some(card) = this.current_google_card(target) {
                    card.confirm_forget = false;
                    match result {
                        Ok(()) => {
                            card.configured = Some(!forget);
                            card.corrupt = false;
                            card.error = None;
                        }
                        Err(error) => card.error = Some(setup_error(error)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn google_setup_button(
        &self,
        target: GoogleUse,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        Button::new("google-setup")
            .ghost()
            .label(s().google_setup.settings)
            .disabled(disabled || self.google_setup.busy())
            .on_click(
                cx.listener(move |this, _, _, cx| this.lookup_google_client(target, false, cx)),
            )
    }

    pub(crate) fn google_setup_card(
        &self,
        surface: GoogleSurface,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let card = self.google_setup.card.as_ref()?;
        let target = card.target;
        if target.surface() != surface || !target.current(self) {
            return None;
        }
        let t = &s().google_setup;
        let busy = self.google_setup.busy();
        let configured = card.configured == Some(true);
        let motion = self.motion_enabled(cx);
        let stepper = GuidedStepper::new(
            "google-setup-stepper",
            vec![
                StepperStep::new(
                    t.create_personal,
                    if configured { StepState::Done } else { StepState::Active },
                ),
                StepperStep::new(
                    t.enable_drive,
                    if configured { StepState::Done } else { StepState::Pending },
                ),
                StepperStep::new(
                    t.import_json,
                    if configured { StepState::Active } else { StepState::Pending },
                ),
            ],
        )
        .motion(motion);

        let mut body = col()
            .gap(px(theme::SPACE_MD))
            .child(stepper)
            .child(muted(t.personal_hint))
            .child(muted(match target {
                GoogleUse::Saves | GoogleUse::Settings { archives: false } => t.save_hint,
                GoogleUse::Archive { .. }
                | GoogleUse::Settings { archives: true }
                | GoogleUse::SettingsConfigure => t.archive_hint,
            }));
        if configured {
            body = body.child(
                AlertBanner::new("google-setup-configured-banner", CalloutTone::Success, t.configured)
                    .compact(true)
                    .motion(motion),
            );
        } else {
            body = body.child(muted(t.create_hint));
        }
        body = body.child(
            row()
                .flex_wrap()
                .gap(px(theme::SPACE_XS))
                .when(!configured, |r| {
                    r.child(
                        Button::new("google-personal")
                            .primary()
                            .label(t.create_personal)
                            .disabled(busy)
                            .on_click(cx.listener(|_, _, _, cx| cx.open_url(PERSONAL))),
                    )
                })
                .child(
                    Button::new("google-enable-drive")
                        .ghost()
                        .label(t.enable_drive)
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(DRIVE))),
                )
                .child(
                    Button::new("google-enable-picker")
                        .ghost()
                        .label(t.enable_picker)
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(PICKER))),
                ),
        );
        if !configured {
            body = body.child(muted(t.migrate_hint));
        }
        if let Some(error) = card.error {
            body = body.child(
                AlertBanner::new("google-setup-error", CalloutTone::Danger, error)
                    .compact(true)
                    .motion(motion),
            );
        }
        if card.confirm_forget {
            body = body.child(
                AlertBanner::new("google-setup-forget-banner", CalloutTone::Warning, t.forget_hint)
                    .compact(true)
                    .motion(motion)
                    .action(
                        Button::new("google-confirm-forget")
                            .small()
                            .danger()
                            .label(t.forget)
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.forget_google_setup(target, cx)
                            })),
                    )
                    .action(
                        Button::new("google-keep")
                            .small()
                            .ghost()
                            .label(s().common.cancel)
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = this.current_google_card(target) {
                                    p.confirm_forget = false;
                                    cx.notify();
                                }
                            })),
                    ),
            );
        } else {
            let mut actions = row().flex_wrap().gap(px(theme::SPACE_XS));
            if configured {
                if target == GoogleUse::SettingsConfigure {
                    actions = actions
                        .child(
                            Button::new("google-setup-connect-saves")
                                .primary()
                                .label(t.connect_saves)
                                .disabled(busy || self.offline())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.connect_google_from(
                                        GoogleUse::Settings { archives: false },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("google-setup-connect-archives")
                                .label(s().cloud_accounts.archives)
                                .disabled(busy || self.offline())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.connect_google_from(
                                        GoogleUse::Settings { archives: true },
                                        cx,
                                    );
                                })),
                        );
                } else {
                    actions = actions.child(
                        Button::new("google-setup-continue")
                            .primary()
                            .label(match target {
                                GoogleUse::Saves => t.connect_saves,
                                GoogleUse::Archive { fetch: false, .. } => t.choose_archives,
                                GoogleUse::Archive { fetch: true, .. } => t.find_bound_archives,
                                GoogleUse::Settings { .. } => s().cloud_accounts.connect,
                                GoogleUse::SettingsConfigure => unreachable!(),
                            })
                            .disabled(busy || self.offline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.connect_google_from(target, cx);
                            })),
                    );
                }
            }
            // Allow importing / directly replacing the OAuth JSON without forcing Forget first.
            let import_btn = Button::new("google-import-json")
                .label(t.import_json)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_google_json(target, cx)
                }));
            actions = actions.child(if configured { import_btn.ghost() } else { import_btn });
            if configured || card.corrupt {
                actions = actions.child(
                    Button::new("google-forget")
                        .ghost()
                        .label(t.forget)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = this.current_google_card(target) {
                                p.confirm_forget = true;
                                cx.notify();
                            }
                        })),
                );
            }
            actions = actions
                .child(
                    Button::new("google-setup-close")
                        .ghost()
                        .label(t.close)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_google_setup(surface);
                            cx.notify();
                        })),
                )
                .when(busy, |r| r.child(Spinner::new()));
            body = body.child(actions);
        }

        Some(section_card(t.title, None, body).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{GoogleSetup, GoogleSurface, GoogleUse, SetupCard};
    use uuid::Uuid;

    #[test]
    fn settings_google_setup_survives_repeated_remote_panel_cleanup() {
        for archives in [true, false] {
            let target = GoogleUse::Settings { archives };
            let request = Uuid::new_v4();
            let mut ui = GoogleSetup {
                card: Some(SetupCard::new(target)),
                operation: Some((target, request)),
                writing: false,
            };
            for _ in 0..3 {
                ui.dismiss(GoogleSurface::Saves);
                ui.dismiss(GoogleSurface::Archive(Uuid::new_v4()));
                assert!(ui.accepts(target, request) && ui.visible());
            }
            ui.dismiss(GoogleSurface::Settings);
            assert!(!ui.accepts(target, request) && !ui.visible());
        }
    }

    #[test]
    fn google_setup_rejects_late_chooser_after_sheet_disappears() {
        let view = Uuid::new_v4();
        let target = GoogleUse::Archive { view, fetch: true };
        let request = Uuid::new_v4();
        let mut ui = GoogleSetup {
            card: Some(SetupCard::new(target)),
            operation: Some((target, request)),
            writing: false,
        };
        ui.dismiss(GoogleSurface::Saves); // The unrelated save sheet does not cancel this chooser.
        assert!(ui.accepts(target, request));
        ui.dismiss(GoogleSurface::Archive(view));
        assert!(!ui.accepts(target, request));
        assert!(ui.card.is_none());
        ui.operation = Some((target, Uuid::new_v4()));
        assert!(!ui.accepts(target, request));
    }

    #[test]
    fn google_setup_lets_confirmed_local_mutation_finish_without_reopening_sheet() {
        let target = GoogleUse::Saves;
        let request = Uuid::new_v4();
        let mut ui = GoogleSetup {
            card: Some(SetupCard::new(target)),
            operation: Some((target, request)),
            writing: true,
        };
        ui.dismiss(GoogleSurface::Saves);
        assert!(ui.card.is_none());
        assert!(ui.accepts(target, request));
        assert!(ui.busy()); // The other sheet cannot mutate the same credential concurrently.
    }
}
