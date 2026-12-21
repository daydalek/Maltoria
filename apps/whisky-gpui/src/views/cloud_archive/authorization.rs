//! Offline recovery may use only the original role, client, account, and binding.
//! Only an explicit UI action may open browser consent or show a file Picker.
use super::*;
use crate::cloud_preferences::CloudPreferences;
use maltoria_saves::remote::cloud::{
    Provider as SaveProvider,
    persist::{self, Role},
};

enum Lookup<T> {
    Session(T),
    Consent(bool),
    SignInNeeded,
    ClientChanged,
    Skipped,
}
fn resolve<T>(
    result: io::Result<Option<T>>,
    remember: bool,
    silent: bool,
) -> io::Result<Lookup<T>> {
    Ok(match result {
        Ok(Some(session)) => Lookup::Session(session),
        Ok(None) => {
            if silent {
                Lookup::SignInNeeded
            } else {
                Lookup::Consent(remember)
            }
        }
        Err(e) if persist::store_unavailable(&e) => {
            if silent {
                Lookup::SignInNeeded
            } else {
                Lookup::Consent(false)
            }
        }
        Err(e) if persist::needs_reauthorization(&e) => {
            if silent {
                Lookup::SignInNeeded
            } else {
                Lookup::Consent(remember)
            }
        }
        Err(e) => return Err(e),
    })
}
fn matches_client(actual: &str, expected: Option<&str>, silent: bool) -> bool {
    expected.map_or(!silent, |expected| {
        !expected.is_empty() && actual == expected
    })
}

impl WhiskyApp {
    pub(crate) fn archive_login_active(&self) -> bool {
        self.cloud_archive_view
            .as_ref()
            .is_some_and(|v| v.authorizing.is_some())
    }

    pub(crate) fn clear_cloud_role(&mut self, role: Role, cx: &mut Context<Self>) {
        // A pending BYOC lookup must not mint a new authorization ticket after logout.
        if role == Role::GoogleSaves {
            self.dismiss_google_setup_saves();
        }
        if role == Role::GoogleArchives
            && let Some(id) = self.cloud_archive_view.as_ref().map(|v| v.id)
        {
            self.dismiss_google_setup(GoogleSurface::Archive(id));
        }
        match role {
            Role::GoogleSaves => self.clear_save_cloud_for(SaveProvider::GoogleDrive),
            Role::OneDriveSaves => self.clear_save_cloud_for(SaveProvider::OneDrive),
            Role::GoogleArchives => { self.clear_archive_role(Provider::GoogleDrive); self.stop_parallel_for_provider(Provider::GoogleDrive, cx); },
            Role::OneDriveArchives => { self.clear_archive_role(Provider::OneDrive); self.stop_parallel_for_provider(Provider::OneDrive, cx); },
        }
    }

    pub(crate) fn clear_google_archive_session(&mut self, cx: &mut Context<Self>) {
        self.clear_archive_role(Provider::GoogleDrive);
        self.stop_parallel_for_provider(Provider::GoogleDrive, cx);
    }

    fn clear_archive_role(&mut self, provider: Provider) {
        let Some(v) = self.cloud_archive_view.as_mut() else {
            return;
        };
        let bound = v.binding.as_ref().is_some_and(|b| b.provider() == provider);
        let transferring = bound && v.transfer.is_some();
        if bound {
            v.active_source = None;
            v.active_client = None;
            v.remembered = None;
            // Do not replace explicit install/cleanup review or already-completed state.
            if v.batch.is_none() && v.prepared.is_none() && v.committed.is_none() && !v.installed()
            {
                v.result = Some(Notice::SignInAgain);
            }
        }
        if v.review_binding
            .as_ref()
            .is_some_and(|(b, _, _)| b.provider() == provider)
        {
            v.review_binding = None;
            v.remembered = None;
        }
        if provider == Provider::OneDrive && v.one.take().is_some() {
            v.remembered = None;
        }
        if v.authorizing == Some(provider) || transferring {
            if let Some(cancel) = &v.cancel {
                cancel.store(true, Ordering::Release);
            }
            v.authorizing = None;
        }
        if transferring {
            self.archive_download_needs_login();
        }
    }

    pub(super) fn archive_auth_job<T: Send + 'static>(
        &mut self,
        provider: Provider,
        cx: &mut Context<Self>,
        work: impl FnOnce(Arc<AtomicBool>) -> io::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, io::Result<T>, &mut Context<Self>) + 'static,
    ) {
        let Some(v) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| !v.busy() && !v.installed())
        else {
            return;
        };
        v.authorizing = Some(provider);
        self.archive_job(cx, work, done);
    }

    fn archive_auth_attention(&mut self, reason: Notice) {
        self.archive_download_needs_login();
        if let Some(v) = self.cloud_archive_view.as_mut() {
            v.active_source = None;
            v.active_client = None;
            v.remembered = None;
            v.result = Some(reason);
        }
    }

    fn release_silent_startup_view(&mut self, silent: bool) {
        if silent
            && self.preview.sheet != Some(PreviewSheet::CloudArchive)
            && self.cloud_archive_view.as_ref().is_some_and(|v| {
                !v.busy()
                    && v.committed.is_none()
                    && v.prepared.is_none()
                    && v.recovered.is_empty()
            })
        {
            self.cloud_archive_view = None;
        }
    }

    fn archive_auth_error(&mut self, e: &io::Error, provider: Provider, fetch: bool, cx: &mut Context<Self>) {
        if e.kind() == io::ErrorKind::Interrupted {
            if let Some(v) = self.cloud_archive_view.as_mut() {
                if fetch && v.durable.as_ref().is_some_and(|d| d.job.phase.cancellable_download()) {
                    v.mark_job(Phase::Paused);
                }
                v.result = Some(Notice::GoogleAuth(s().google_setup.authorization_cancelled));
            }
            self.refresh_saved_downloads(cx);
            return;
        }
        if fetch && queue::source_failure(e) == Phase::SourceChanged
        {
            if let Some(v) = self.cloud_archive_view.as_mut() {
                v.active_source = None;
                if v.mark_job(Phase::SourceChanged) {
                    v.result = v.durable.is_none().then_some(Notice::SourceChanged);
                }
            }
            self.refresh_saved_downloads(cx);
            return;
        }
        if fetch
            && provider == Provider::GoogleDrive
            && maltoria_saves::remote::cloud::GoogleAuthIssue::from_io(e).is_some()
        {
            self.archive_auth_attention(Notice::GoogleAuth(google_auth_hint(e)));
            self.refresh_saved_downloads(cx);
            return;
        }
        if fetch
            && (persist::needs_reauthorization(e) || e.kind() == io::ErrorKind::PermissionDenied)
        {
            self.archive_auth_attention(Notice::SignInAgain);
            self.refresh_saved_downloads(cx);
            return;
        }
        if fetch && let Some(v) = self.cloud_archive_view.as_mut()
            && v.durable.as_ref().is_some_and(|d| d.job.phase.cancellable_download())
        {
            v.active_source = None;
            if v.mark_job(queue::source_failure(e)) { v.result = None; }
            self.refresh_saved_downloads(cx);
            return;
        }
        if let Some(v) = self.cloud_archive_view.as_mut() {
            v.result = Some(if provider == Provider::GoogleDrive {
                Notice::GoogleAuth(google_auth_hint(e))
            } else {
                Notice::Failed
            });
        }
    }

    fn checked_binding(&self, provider: Provider) -> Option<Binding> {
        let v = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| !v.busy() && !v.installed())?;
        v.binding
            .as_ref()
            .filter(|b| b.provider() == provider && b.verify().is_ok())
            .cloned()
    }
    fn binding_still_selected(&self, expected: &Binding) -> bool {
        self.cloud_archive_view
            .as_ref()
            .and_then(|v| v.binding.as_ref())
            .is_some_and(|b| b.same_id(expected) && b.objects() == expected.objects())
    }

    pub(super) fn google_archive(&mut self, fetch: bool, cx: &mut Context<Self>) {
        if self.offline() || (fetch && !self.archive_retry_allowed()) { return; }
        if self.cloud_pref_pending() {
            return;
        }
        if let Some(v) = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| !v.busy() && !v.installed())
        {
            self.connect_google_from(GoogleUse::Archive { view: v.id, fetch }, cx);
        }
    }

    pub(crate) fn start_google_archive(
        &mut self,
        picker: GoogleArchivePicker,
        fetch: bool,
        cx: &mut Context<Self>,
    ) {
        self.lookup_google_archive(Some(picker), fetch, false, cx);
    }

    pub(super) fn resume_google_download(&mut self, cx: &mut Context<Self>) {
        self.lookup_google_archive(None, true, true, cx);
    }

    fn lookup_google_archive(
        &mut self,
        picker: Option<GoogleArchivePicker>,
        fetch: bool,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if self.offline() || (fetch && !self.archive_retry_allowed()) { return; }
        if self.cloud_pref_pending() {
            return;
        }
        let provider = Provider::GoogleDrive;
        let selection = if fetch {
            let Some(binding) = self.checked_binding(provider) else {
                return;
            };
            let chosen = self.cloud_archive_view.as_ref().and_then(|v| v.chosen_archive_group);
            let entry = match binding.group_entry(chosen) {
                Ok(entry) => entry,
                Err(e) => {
                    if archive::is_incomplete_volumes(&e)
                        && let Some(v) = self.cloud_archive_view.as_mut()
                    {
                        v.result = Some(Notice::IncompleteVolumes);
                        cx.notify();
                    }
                    return;
                }
            };
            Some((binding, entry))
        } else {
            None
        };
        let expected = selection.clone();
        let client_fingerprint = if fetch {
            self.archive_download_client().map(str::to_owned)
        } else {
            None
        };
        self.archive_auth_job(
            provider,
            cx,
            move |_| {
                let prefs = CloudPreferences::load();
                if silent && !prefs.resume_downloads_on_startup {
                    return Ok((None, Lookup::Skipped));
                }
                let picker = match picker {
                    Some(picker) => picker,
                    None => match crate::google_byoc::load().ok().flatten() {
                        Some(client) => client.archive_picker(),
                        None => return Ok((None, Lookup::SignInNeeded)),
                    },
                };
                let fp = picker.client_fingerprint();
                if !matches_client(&fp, client_fingerprint.as_deref(), silent) {
                    return Ok((None, Lookup::ClientChanged));
                }
                // BYOC keyring access may have waited while another window
                // changed the device policy. Read again at the restore boundary.
                let prefs = CloudPreferences::load();
                if silent && !prefs.resume_downloads_on_startup {
                    return Ok((None, Lookup::Skipped));
                }
                let restored = match expected.as_ref() {
                    Some((binding, entry)) => picker.clone().restore(binding, *entry, prefs.remember_login),
                    None => Ok(None),
                };
                Ok((
                    Some(picker),
                    resolve(restored, prefs.remember_login, silent)?,
                ))
            },
            move |this, result, cx| {
                let selection_still_active = |app: &Self, binding: &Binding, entry: usize| {
                    app.binding_still_selected(binding)
                        && app.cloud_archive_view.as_ref().and_then(ArchiveView::bound_group) == Some(entry)
                };
                if selection.as_ref().is_some_and(|(binding, entry)| {
                    !selection_still_active(this, binding, *entry)
                })
                {
                    return;
                }
                match result {
                    Ok((_, Lookup::Session(source))) => {
                        let v = this.cloud_archive_view.as_mut().unwrap();
                        v.remembered = Some(source.remembered());
                        v.active_client = Some(source.client_fingerprint());
                        this.fetch_selected_archive(Arc::new(source), cx);
                    }
                    Ok((Some(picker), Lookup::Consent(remember))) if !silent && !this.offline() => {
                        let consent = if fetch {
                            picker.start_sign_in(selection.as_ref().map(|(binding, entry)| (binding, *entry)), remember)
                        } else {
                            picker.start_selection(remember)
                        };
                        let Ok(consent) = consent else {
                            this.cloud_archive_view.as_mut().unwrap().result =
                                Some(Notice::GoogleAuth(s().google_setup.callback_failed));
                            return;
                        };
                        cx.open_url(consent.url().as_ref());
                        let (selected, updates) = smol::channel::bounded(1);
                        if !fetch {
                            this.cloud_archive_view.as_mut().unwrap().activity =
                                Some(ArchiveActivity::DriveSelection);
                            cx.spawn(async move |this, cx| {
                                let Ok(attempt) = updates.recv().await else { return };
                                let _ = this.update(cx, |this, cx| {
                                    if let Some(v) = this.cloud_archive_view.as_mut()
                                        && v.activity == Some(ArchiveActivity::DriveSelection)
                                        && v.cancel.as_ref().is_some_and(|c| Arc::ptr_eq(c, &attempt)
                                            && !c.load(Ordering::Acquire))
                                    {
                                        v.activity = Some(ArchiveActivity::DriveMetadata);
                                        cx.notify();
                                    }
                                });
                            }).detach();
                        }
                        this.archive_auth_job(
                            provider,
                            cx,
                            move |cancel| consent.finish_with_selection(&cancel, |_| {
                                let _ = selected.try_send(cancel.clone());
                            }),
                            move |this, result, cx| match result {
                                Ok((source, objects)) if fetch => {
                                    let Some((binding, entry)) = selection.as_ref() else {
                                        return;
                                    };
                                    if !selection_still_active(this, binding, *entry) {
                                        return;
                                    }
                                    let v = this.cloud_archive_view.as_mut().unwrap();
                                    if !binding.selected_objects(Some(*entry)).is_ok_and(|pinned| {
                                        pinned.len() == objects.len()
                                            && pinned.iter().zip(&objects).all(|(expected, object)| same_object(expected, object))
                                    }) {
                                        if v.mark_job(Phase::SourceChanged) {
                                            v.result = Some(Notice::SourceChanged);
                                        }
                                        return;
                                    }
                                    v.remembered = Some(source.remembered());
                                    v.active_client = Some(source.client_fingerprint());
                                    this.fetch_selected_archive(Arc::new(source), cx);
                                }
                                Ok((source, objects)) => {
                                    let v = this.cloud_archive_view.as_mut().unwrap();
                                    match archive::BindingPreview::new(objects) {
                                        Ok(preview) => {
                                            v.remembered = Some(source.remembered());
                                            let fp = source.client_fingerprint();
                                            v.offer_archive_binding(preview, Arc::new(source), fp);
                                        }
                                        Err(e) => v.result = Some(if archive::is_incomplete_volumes(&e){Notice::IncompleteVolumes}else{Notice::Failed}),
                                    }
                                }
                                Err(e) => this.archive_auth_error(&e, provider, fetch, cx),
                            },
                        );
                    }
                    Ok((_, Lookup::Skipped)) => this.release_silent_startup_view(silent),
                    Ok((_, Lookup::ClientChanged)) => {
                        this.archive_auth_attention(Notice::ClientChanged);
                        this.release_silent_startup_view(silent);
                    }
                    Ok(_) => {
                        this.archive_auth_attention(Notice::SignInAgain);
                        this.release_silent_startup_view(silent);
                    }
                    Err(e) => {
                        this.archive_auth_error(&e, provider, fetch, cx);
                        this.release_silent_startup_view(silent);
                    }
                }
            },
        );
    }

    pub(super) fn onedrive_archive(&mut self, fetch: bool, cx: &mut Context<Self>) {
        self.lookup_onedrive_archive(fetch, false, cx);
    }
    pub(super) fn resume_onedrive_download(&mut self, cx: &mut Context<Self>) {
        self.lookup_onedrive_archive(true, true, cx);
    }

    fn lookup_onedrive_archive(&mut self, fetch: bool, silent: bool, cx: &mut Context<Self>) {
        if self.offline() || (fetch && !self.archive_retry_allowed()) { return; }
        if self.cloud_pref_pending() {
            return;
        }
        let provider = Provider::OneDrive;
        let binding = if fetch {
            self.checked_binding(provider)
        } else {
            None
        };
        if fetch && binding.is_none() {
            return;
        }
        let expected = binding.clone();
        let client_fingerprint = if fetch {
            self.archive_download_client().map(str::to_owned)
        } else {
            None
        };
        self.archive_auth_job(
            provider,
            cx,
            move |_| {
                let prefs = CloudPreferences::load();
                if silent && !prefs.resume_downloads_on_startup {
                    return Ok(Lookup::Skipped);
                }
                let picker = OneDriveArchivePicker::configured()?;
                if !matches_client(
                    &picker.client_fingerprint(),
                    client_fingerprint.as_deref(),
                    silent,
                ) {
                    return Ok(Lookup::ClientChanged);
                }
                let account = expected.as_ref().map(|b| b.objects()[0].account.as_str());
                let prefs = CloudPreferences::load();
                if silent && !prefs.resume_downloads_on_startup {
                    return Ok(Lookup::Skipped);
                }
                resolve(picker.restore(account, prefs.remember_login), prefs.remember_login, silent)
            },
            move |this, result, cx| {
                if binding
                    .as_ref()
                    .is_some_and(|b| !this.binding_still_selected(b))
                {
                    return;
                }
                match result {
                    Ok(Lookup::Session(source)) => this.one_archive_authorized(source, binding, cx),
                    Ok(Lookup::Consent(remember)) if !silent && !this.offline() => {
                        let labels = &s().cloud_archive;
                        let auth = OneDriveArchivePicker::configured().and_then(|picker| {
                            match binding.as_ref() {
                                Some(b) => picker.start_for_account(
                                    labels.auth_received,
                                    labels.failed,
                                    remember,
                                    &b.objects()[0].account,
                                ),
                                None => picker.start_with_policy(
                                    labels.auth_received,
                                    labels.failed,
                                    remember,
                                ),
                            }
                        });
                        let Ok(auth) = auth else {
                            this.cloud_archive_view.as_mut().unwrap().result =
                                Some(Notice::SignInFailed);
                            return;
                        };
                        cx.open_url(auth.url());
                        this.archive_auth_job(
                            provider,
                            cx,
                            move |cancel| auth.finish(&cancel),
                            move |this, result, cx| match result {
                                Ok(source) => this.one_archive_authorized(source, binding, cx),
                                Err(e) => this.archive_auth_error(&e, provider, fetch, cx),
                            },
                        );
                    }
                    Ok(Lookup::Skipped) => this.release_silent_startup_view(silent),
                    Ok(Lookup::ClientChanged) => {
                        this.archive_auth_attention(Notice::ClientChanged);
                        this.release_silent_startup_view(silent);
                    }
                    Ok(_) => {
                        this.archive_auth_attention(Notice::SignInAgain);
                        this.release_silent_startup_view(silent);
                    }
                    Err(e) => {
                        this.archive_auth_error(&e, provider, fetch, cx);
                        this.release_silent_startup_view(silent);
                    }
                }
            },
        );
    }

    fn one_archive_authorized(
        &mut self,
        source: OneDriveArchive,
        expected: Option<Binding>,
        cx: &mut Context<Self>,
    ) {
        let remembered = source.remembered();
        if let Some(binding) = expected {
            if !self.binding_still_selected(&binding)
                || source.account() != binding.objects()[0].account
            {
                self.archive_auth_attention(Notice::SignInAgain);
                return;
            }
            let v = self.cloud_archive_view.as_mut().unwrap();
            v.remembered = Some(remembered);
            v.active_client = Some(source.client_fingerprint());
            self.fetch_selected_archive(Arc::new(source), cx);
        } else {
            let source = Arc::new(source);
            self.archive_auth_job(
                Provider::OneDrive,
                cx,
                move |_| Ok((source.list(None)?, source)),
                move |this, result, _| {
                    let v = this.cloud_archive_view.as_mut().unwrap();
                    match result {
                        Ok((entries, source)) => {
                            v.remembered = Some(remembered);
                            v.one = Some(OneDriveSelection {
                                source,
                                entries,
                                folders: vec![],
                                selected: BTreeSet::new(),
                            });
                            v.result = None;
                        }
                        Err(_) => v.result = Some(Notice::Failed),
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lookup, matches_client, resolve};
    use std::io;

    #[gpui_kit::test]
    fn archive_disconnect_ignores_a_late_completion_without_clearing_binding(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Binding, Notice, Provider, Role, WhiskyApp, archive};
        use sha2::{Digest, Sha256};
        use std::sync::atomic::Ordering;
        use uuid::Uuid;
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let win = cx.add_window(|w, cx| {
            WhiskyApp::new_with_bridge(
                w,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        win.update(cx, |app, _, cx| {
            app.open_archive_work("fixture".into(), key, "/tmp/fixture".into(), None, cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, win, |app| {
            app.cloud_archive_view.as_ref().is_some_and(|v| v.busy())
        });
        let (release, listener) = std::sync::mpsc::channel();
        win.update(cx, |app, _, cx| {
            let v = app.cloud_archive_view.as_mut().unwrap();
            v.binding = Some(
                Binding::new(vec![archive::RemoteObject {
                    provider: Provider::GoogleDrive,
                    account: "demo-account".into(),
                    drive: "drive".into(),
                    item: "part".into(),
                    revision: "1".into(),
                    name: "fixture.zip".into(),
                    length: 10,
                    sha256: Some("a".repeat(64)),
                    quick_xor: None,
                    parent_key: None,
                }])
                .unwrap(),
            );
            app.archive_auth_job(
                Provider::GoogleDrive,
                cx,
                move |_| {
                    listener.recv().unwrap();
                    Ok(())
                },
                |_, _, _| panic!("a completion for a disconnected role must be discarded"),
            );
            app.clear_cloud_role(Role::OneDriveArchives, cx);
            assert!(
                !app.cloud_archive_view
                    .as_ref()
                    .unwrap()
                    .cancel
                    .as_ref()
                    .unwrap()
                    .load(Ordering::Acquire)
            );
            app.clear_cloud_role(Role::GoogleArchives, cx);
            release.send(()).unwrap();
        })
        .unwrap();
        crate::saves::await_save_worker(cx, win, |app| {
            app.cloud_archive_view.as_ref().is_some_and(|v| v.busy())
        });
        win.update(cx, |app, _, _| {
            let v = app.cloud_archive_view.as_ref().unwrap();
            assert_eq!(
                v.binding.as_ref().unwrap().objects()[0].account,
                "demo-account"
            );
            assert!(v.active_source.is_none());
            assert!(matches!(v.result, Some(Notice::SignInAgain)));
        })
        .unwrap();
    }

    #[test]
    fn confirmed_identity_mismatch_never_opens_browser_consent() {
        use maltoria_saves::remote::cloud::GoogleAuthIssue;
        for silent in [false, true] {
            let error = resolve::<()>(Err(GoogleAuthIssue::WrongAccount.error()), true, silent);
            assert!(error.is_err());
        }
    }

    #[test]
    fn automatic_resume_rejects_unknown_and_different_oauth_clients() {
        assert!(matches_client("a", Some("a"), true));
        assert!(!matches_client("b", Some("a"), false));
        assert!(!matches_client("a", None, true));
        assert!(matches_client("a", None, false));
        assert!(matches!(
            resolve::<()>(Ok(None), true, true),
            Ok(Lookup::SignInNeeded)
        ));
        assert!(matches!(
            resolve::<()>(Ok(None), true, false),
            Ok(Lookup::Consent(true))
        ));
        assert!(resolve::<()>(Err(io::ErrorKind::TimedOut.into()), true, false).is_err());
    }
}
