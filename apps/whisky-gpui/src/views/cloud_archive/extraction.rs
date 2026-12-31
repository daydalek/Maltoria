//! Private archive staging and an explicitly opened external fallback workspace.
use super::*;
use maltoria_saves::archive_install::external::{Candidate, Workspace};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct Scope {
    #[serde(skip)]
    view: Uuid,
    job: Uuid,
    work: Option<Uuid>,
    key: String,
    binding: Uuid,
    group: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    selected_groups: Vec<usize>,
    target: PathBuf,
    target_node: (u64, u64),
    container: PathBuf,
    container_node: (u64, u64),
}
impl Scope {
    fn capture(v: &ArchiveView, j: &Job) -> Option<Self> {
        let binding = v.binding.as_ref()?;
        if !j.matches(&v.key, binding, Path::new(&v.container), v.cloud_work)
            || v.bound_group() != j.group_entry
        {
            return None;
        }
        let a = j.approved_install(v.install_root.as_deref()?).ok()?;
        Some(Self {
            view: v.id,
            job: j.id,
            work: v.cloud_work,
            key: v.key.clone(),
            binding: binding.cache_id(),
            group: j.group_entry?,
            selected_groups: binding.selected_groups(),
            target: a.library,
            target_node: a.library_node,
            container: a.container,
            container_node: a.container_node,
        })
    }
    // Reconstruct the original locator even when the picker now shows another
    // destination or the cancelled download no longer has a live view.
    pub(super) fn job_history(j: &Job) -> io::Result<Option<String>> {
        let (Some(group), Some(target)) = (j.group_entry, j.destination.as_ref()) else {
            return Ok(None);
        };
        let Some((container_node, target_node)) = j.extraction_nodes() else {
            return Ok(None);
        };
        Self {
            view: Uuid::nil(),
            job: j.id,
            work: j.cloud_work,
            key: j.key.clone(),
            binding: j.binding.cache_id(),
            group,
            selected_groups: j.binding.selected_groups(),
            target: target.clone(),
            target_node,
            container: j.container.clone(),
            container_node,
        }.durable_key().map(Some)
    }
    pub(super) fn durable_key(&self) -> io::Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
    pub(super) fn still_bound(v: &ArchiveView) -> bool {
        let Some(b) = v.binding.as_ref() else {
            return false;
        };
        let Ok(stored) = binding_store().and_then(|store| store.load(&v.key)) else {
            return false;
        };
        let stored = stored.or_else(|| {
            let work = v.cloud_work?;
            load_archive_shelf()
                .ok()?
                .into_iter()
                .find(|w| w.id == work && w.container == v.container && !w.registered)?
                .migration?
                .binding()
        });
        stored.is_some_and(|current| {
            current.same_id(b)
                && current.objects() == b.objects()
                && current.group_entry(v.chosen_archive_group).ok() == v.bound_group()
                && current.preferred_group() == b.preferred_group()
                && current.selected_groups() == b.selected_groups()
        })
    }
    pub(super) fn current(v: &ArchiveView) -> Option<Self> {
        Self::capture(v, &v.durable.as_ref()?.job)
    }
}
#[derive(Debug)]
pub(super) struct Foreground {
    scope: Scope,
    attempt: Option<Uuid>,
}
impl Foreground {
    pub(super) fn new(v: &ArchiveView, j: &Job) -> Option<Self> {
        Some(Self {
            scope: Scope::capture(v, j)?,
            attempt: None,
        })
    }
    pub(super) fn begin(&mut self, attempt: Uuid) -> bool {
        if self.attempt.is_some() {
            return false;
        }
        self.attempt = Some(attempt);
        true
    }
    pub(super) fn reset_attempt(&mut self) {
        self.attempt = None;
    }
    /// An explicit download-and-import request permits private preparation of
    /// that same verified batch, including when no sheet is visible. It does
    /// not authorize system.open or registration.
    pub(super) fn authorizes_preparation(
        &self, v: &ArchiveView, attempt: Option<Uuid>,
    ) -> bool {
        self.matches_attempt(Scope::current(v).as_ref(), attempt)
            && Scope::still_bound(v)
            && !v.busy() && !v.recovery_warning && v.recovered.is_empty()
            && v.prepared.is_none() && v.committed.is_none()
    }

    fn matches_attempt(&self, scope: Option<&Scope>, attempt: Option<Uuid>) -> bool {
        attempt.is_some() && self.attempt == attempt && Some(&self.scope) == scope
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dispatch {
    // Only set by this process, for a freshly copied workspace it has never sent.
    NeverSent,
    Requested,
    // A recovered locator or another attempt can never prove it was not opened.
    Unknown,
}

pub(super) struct Followup {
    scope: Scope,
    workspace: Arc<Workspace>,
    previous: Option<Arc<Workspace>>,
    dispatch: Dispatch,
    choices: Vec<Candidate>,
    /// Only a plausible suggestion; consent is the explicit import action.
    selected: Option<usize>,
    picker: Option<Uuid>,
    scan_error: bool,
}
impl Followup {
    fn selected_choice(&self) -> Option<&Candidate> {
        self.selected.and_then(|i| self.choices.get(i))
    }

    fn browse_path(&self) -> io::Result<PathBuf> {
        self.workspace
            .browse_path(self.selected_choice())
            .or_else(|_| self.workspace.browse_path(None))
    }
}
pub(super) struct Flow {
    pub(super) generation: Uuid,
    followup: Option<Followup>,
}
impl Default for Flow {
    fn default() -> Self {
        Self {
            generation: Uuid::new_v4(),
            followup: None,
        }
    }
}
impl Flow {
    pub(super) fn has_result(&self, v: &ArchiveView) -> bool {
        self.followup
            .as_ref()
            .is_some_and(|f| Some(&f.scope) == Scope::current(v).as_ref())
    }

    pub(super) fn workspaces_for_cleanup(&self, v: &ArchiveView) -> Vec<Arc<Workspace>> {
        let Some(f) = self
            .followup
            .as_ref()
            .filter(|f| Some(&f.scope) == Scope::current(v).as_ref())
        else {
            return Vec::new();
        };
        [Some(f.workspace.clone()), f.previous.clone()]
            .into_iter()
            .flatten()
            .collect()
    }
    pub(super) fn revoke(&mut self) {
        self.generation = Uuid::new_v4();
    }
    pub(super) fn revoke_auto(&mut self) {
        // Focus changes revoke only a pending system-open click, not private staging.
        self.revoke();
    }
}

impl WhiskyApp {
    /// Revalidate the exact cached group, then copy/re-hash off the UI thread.
    pub(super) fn start_external(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.service_available("system.open")
            || self.preview.sheet != Some(PreviewSheet::CloudArchive)
            || cx.active_window().is_none()
        {
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            !v.busy()
                && !v.installed()
                && !v.published_or_unknown()
                && v.recovered.is_empty()
                && !v.recovery_warning
                && v.prepared.is_none()
                && v.committed.is_none()
                && matches!(v.result, Some(Notice::OpenOutside))
        }) else {
            return;
        };
        let Some(scope) = Scope::current(v) else {
            return;
        };
        if v.batch_group() != Some(index) || !Scope::still_bound(v) {
            return;
        }
        // If visibility changed during local preparation, the user can open that
        // exact fresh copy once without copying all volumes a second time. A
        // bookmark, prior request, or uncertain proof cannot use this path.
        if v.batch
                .as_ref()
                .is_some_and(|b| b.checked_group_files(index).is_ok())
            && let Some(f) = v
                .external
                .followup
                .as_mut()
                .filter(|f| f.scope == scope && f.dispatch == Dispatch::NeverSent)
        {
            if let Ok(path) = f.workspace.dispatch_path()
                && let Some(path) = path.to_str()
            {
                // Consume before sending even if the system helper won't answer.
                f.dispatch = Dispatch::Requested;
                f.picker = None;
                v.external.generation = Uuid::new_v4();
                v.result = Some(Notice::OpenOutside);
                self.bridge.open(&v.container, path);
                cx.notify();
                return;
            }
            // Failed proof must never be "repaired" by reusing this path later.
            f.dispatch = Dispatch::Unknown;
        }
        // Real retries stage fresh, never using a previous archive application's
        // working directory or releasing its output. Cold recovery only reviews.
        // Once the user chooses the interactive fallback, use its original
        // foreground lifecycle and recovery bookmark, not private-stage parking.
        v.managed_preparation=false;
        let previous = v
            .external
            .followup
            .as_ref()
            .filter(|f| f.scope == scope)
            .map(|f| f.workspace.clone());
        let attempt = Uuid::new_v4();
        v.external.revoke();
        let generation = v.external.generation;
        let result = (|| {
            let root = data_root()?;
            let batch = v.batch.as_ref().ok_or(io::ErrorKind::NotFound)?;
            // The managed attempt has explicitly classified this batch as
            // unsupported. Pin the verified files; never expose the originals.
            let (entry, parts) = batch.extraction_inputs_for_review(index)?;
            Ok::<_, io::Error>((root, entry, parts))
        })();
        let (root, entry, parts) = match result {
            Ok(x) => x,
            Err(_) => {
                v.result = Some(Notice::Failed);
                cx.notify();
                return;
            }
        };
        let Ok(bookmark_key) = scope.durable_key() else {
            return;
        };
        // Dismissing the sheet must not release the sweep guard between
        // publishing a workspace and recording its recovery bookmark.
        let Some(lease) = v.durable.as_ref().map(|d| d.lease.clone()) else { return };
        let mut budget = self.download_registry.install_budget();
        v.activity = Some(ArchiveActivity::PreparingExternal);
        self.archive_prepare_job(
            cx,
            move |stop| {
                let _lease = lease;
                let space = Workspace::prepare_with_budget(&root, attempt, entry, parts, &stop, &mut budget)?;
                archive::remember_extraction(&root, &bookmark_key, &space)?;
                Ok(space)
            },
            move |this, result, cx| {
                let visible = cx.active_window().is_some()
                    && this.preview.sheet == Some(PreviewSheet::CloudArchive)
                    && this.service_available("system.open");
                let Some(v) = this.cloud_archive_view.as_mut() else {
                    return;
                };
                let Ok(space) = result else {
                    v.result = Some(
                        match result.err().as_ref() {
                            Some(e) if archive::space_budget::stage_waiting_for_space(e) => Notice::VolumeBusy,
                            Some(e) if e.kind() == io::ErrorKind::StorageFull => Notice::LowSpace,
                            _ => Notice::Failed,
                        },
                    );
                    return;
                };
                if Scope::current(v).as_ref() != Some(&scope) || v.batch_group() != Some(index) {
                    return;
                }
                let can_send = visible
                    && Scope::still_bound(v)
                    && v.external.generation == generation
                    && matches!(v.result, Some(Notice::OpenOutside))
                    && !v.busy()
                    && v.prepared.is_none()
                    && v.committed.is_none()
                    && v.batch
                        .as_ref()
                        .is_some_and(|b| b.checked_group_files(index).is_ok());
                let path = can_send.then(|| space.dispatch_path()).transpose();
                let dispatch = path
                    .as_ref()
                    .ok()
                    .and_then(|p| p.as_deref())
                    .and_then(Path::to_str);
                v.external.followup = Some(Followup {
                    scope,
                    workspace: Arc::new(space),
                    previous,
                    dispatch: if dispatch.is_some() {
                        Dispatch::Requested
                    } else if path.is_err() {
                        Dispatch::Unknown
                    } else {
                        Dispatch::NeverSent
                    },
                    choices: vec![],
                    selected: None,
                    picker: None,
                    scan_error: false,
                });
                v.result = Some(Notice::OpenOutside);
                if let Some(path) = dispatch {
                    // This is only a dispatch. Discovery never implies extraction completion.
                    this.bridge.open(&v.container, path);
                }
                this.observe_external_results(cx);
            },
        );
    }

    /// Materialize a remembered locator only on a user-opened review sheet.
    /// No repeated OS open, implicit import, or search for unrelated workspaces.
    pub(super) fn recover_external_result(&mut self, cx: &mut Context<Self>) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return;
        }
        let Some(v) = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| !v.busy() && v.external.followup.is_none())
        else {
            return;
        };
        let Some(scope) = Scope::current(v) else {
            return;
        };
        let setup = (|| -> io::Result<_> {
            let root = data_root()?;
            let mark = archive::read_extraction(&root, &scope.durable_key()?)?
                .ok_or(io::ErrorKind::NotFound)?;
            let index = v.batch_group().ok_or(io::ErrorKind::InvalidInput)?;
            let batch = v.batch.as_ref().ok_or(io::ErrorKind::NotFound)?;
            let (entry, parts) = batch.extraction_inputs_for_review(index)?;
            Ok((root, mark, entry, parts))
        })();
        let Ok((root, mark, entry, parts)) = setup else {
            return;
        };
        self.archive_job(
            cx,
            move |stop| Workspace::recover(&root, mark, &entry, parts, &stop),
            move |app, result, cx| {
                let Some(v) = app.cloud_archive_view.as_mut() else {
                    return;
                };
                if let Ok(space) = result
                    && Scope::current(v).as_ref() == Some(&scope)
                    && Scope::still_bound(v)
                {
                    v.external.followup = Some(Followup {
                        scope,
                        workspace: Arc::new(space),
                        previous: None,
                        dispatch: Dispatch::Unknown,
                        choices: vec![],
                        selected: None,
                        picker: None,
                        scan_error: false,
                    });
                    v.result = Some(Notice::OpenOutside);
                    app.observe_external_results(cx);
                }
            },
        );
    }

    fn observe_external_results(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_ref() else {
            return;
        };
        let Some(f) = v.external.followup.as_ref() else {
            return;
        };
        let space = Arc::downgrade(&f.workspace);
        let id = v.id;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let Ok(run) = this.update(cx, |app, cx| {
                    let Some(v) = app.cloud_archive_view.as_ref().filter(|v| v.id == id) else {
                        return None;
                    };
                    let f = v.external.followup.as_ref()?;
                    if !std::sync::Weak::ptr_eq(&space, &Arc::downgrade(&f.workspace))
                        || v.prepared.is_some()
                        || v.committed.is_some()
                        || v.installed()
                    {
                        return None;
                    }
                    Some(
                        !v.busy()
                            && app.preview.sheet == Some(PreviewSheet::CloudArchive)
                            && cx.active_window().is_some(),
                    )
                }) else {
                    break;
                };
                match run {
                    None => break,
                    Some(false) => continue,
                    Some(true) => {}
                }
                let Some(ws) = space.upgrade() else {
                    break;
                };
                let elapsed = cx
                    .background_executor()
                    .spawn(async move { ws.candidates() })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if let Some(v) = app.cloud_archive_view.as_mut().filter(|v| v.id == id)
                        && let Some(f) = v.external.followup.as_mut().filter(|f| {
                            std::sync::Weak::ptr_eq(&space, &Arc::downgrade(&f.workspace))
                        })
                    {
                        let failed = elapsed.is_err();
                        let list = elapsed.unwrap_or_default();
                        if list != f.choices || failed != f.scan_error {
                            let prev = f.selected.and_then(|i| f.choices.get(i)).cloned();
                            f.selected = if list.len() == 1 {
                                Some(0)
                            } else {
                                prev.and_then(|p| list.iter().position(|x| x == &p))
                            };
                            f.choices = list;
                            f.scan_error = failed;
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }
}
pub(super) enum Folder {
    Chosen(PathBuf),
    Private(Arc<Workspace>, PathBuf),
    Suggested(Arc<Workspace>, Candidate),
}
impl Folder {
    pub(super) fn check(&self) -> bool {
        match self {
            Self::Chosen(p) | Self::Private(_, p) => p
                .canonicalize()
                .is_ok_and(|x| x == *p && local_install_path(&x)),
            // Matched/revalidated by the background worker on either side of copying.
            Self::Suggested(_, _) => true,
        }
    }
    pub(super) fn prepare(
        &self,
        root: &Path,
        node: (u64, u64),
        stop: &AtomicBool,
        budget: &mut impl archive_install::StagingBudget,
    ) -> io::Result<(PreparedInstall, Option<archive_install::external::ImportedOutput>)> {
        let (stage, receipt) = match self {
            Self::Chosen(path) => {
                let stage = archive_install::prepare_directory_at_with_budget(path, root, node, stop, budget)?;
                return Ok((stage, None));
            }
            Self::Private(ws, path) => ws.track_import(path, || {
                archive_install::prepare_directory_at_with_budget(path, root, node, stop, budget)
            })?,
            Self::Suggested(ws, c) => ws.track_import(&ws.browse_path(Some(c))?, || {
                ws.prepare_candidate_with_budget(c, root, node, stop, budget)
            })?,
        };
        Ok((stage, Some(receipt)))
    }
}
impl WhiskyApp {
    pub(super) fn accepted_manual_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut() else {
            return;
        };
        let result = (|| -> io::Result<Folder> {
            let path = path.canonicalize()?;
            let data = data_root()?;
            // No selecting another job, the shared cache, mixed input volumes or the library itself.
            if path.starts_with(&data) {
                let f = v
                    .external
                    .followup
                    .as_ref()
                    .filter(|f| Some(&f.scope) == Scope::current(v).as_ref())
                    .ok_or(io::ErrorKind::InvalidInput)?;
                let private = f.workspace.workspace_path()?;
                let result = private.join("result");
                let volumes = private.join("volumes");
                if !path.starts_with(result) && !(path != volumes && path.starts_with(volumes)) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                return Ok(Folder::Private(f.workspace.clone(), path));
            }
            Ok(Folder::Chosen(path))
        })();
        let Ok(path) = result else {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        };
        self.prepare_archive_with_intent(Some(path), false, cx);
    }
    fn confirm_suggestion(&mut self, choice: Candidate, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let Some(f) = v
            .external
            .followup
            .as_ref()
            .filter(|f| Some(&f.scope) == Scope::current(v).as_ref())
        else {
            return;
        };
        if f.selected.and_then(|i| f.choices.get(i)) != Some(&choice) {
            return;
        }
        let ws = f.workspace.clone();
        // Review the staged output and choose an executable explicitly.
        self.prepare_archive_with_intent(Some(Folder::Suggested(ws, choice)), false, cx);
    }
    fn choose_external_folder(&mut self, cx: &mut Context<Self>) {
        let available = self.service_available("system.chooseFolders");
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let current = Scope::current(v);
        if available
            && let Some(f) = v
                .external
                .followup
                .as_mut()
                .filter(|f| Some(&f.scope) == current.as_ref())
            && let Ok(root) = f.browse_path()
            && let Some(start) = root.to_str()
        {
            // Correlated request instead of a global next-picker bit; late replies cannot
            // attach an old directory to the new work or another extraction attempt.
            let id = Uuid::new_v4();
            f.picker = Some(id);
            self.bridge
                .choose_folders(&format!("external-extraction-{id}"), start);
        } else {
            self.archive_picker(Picker::ExtractedFolder, cx);
        }
    }
    pub(crate) fn external_folder_chosen(
        &mut self,
        purpose: String,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let current = Scope::current(v);
        let Some(f) = v
            .external
            .followup
            .as_mut()
            .filter(|f| Some(&f.scope) == current.as_ref())
        else {
            return;
        };
        if purpose
            .strip_prefix("external-extraction-")
            .and_then(|s| Uuid::parse_str(s).ok())
            .is_none_or(|id| Some(id) != f.picker)
        {
            return;
        }
        f.picker = None;
        if let [path] = paths.as_slice() {
            let path = Path::new(path);
            // Choosing a suggested folder only selects it for explicit import.
            // In particular a mixed flat output beside the archives must go
            // through the filtered trusted Candidate path, not generic copy.
            if let Some(i) = f.choices.iter().position(|c| {
                f.workspace
                    .browse_path(Some(c))
                    .is_ok_and(|candidate| candidate == path)
            }) {
                f.selected = Some(i);
                cx.notify();
                return;
            }
            self.accepted_manual_folder(path.into(), cx);
        }
    }

    pub(super) fn external_controls(&self, v: &ArchiveView, busy: bool, cx: &Context<Self>) -> Div {
        let t = &s().cloud_archive;
        let mut box_ = col().gap(px(theme::SPACE_SM));
        // Rendering should not walk the filesystem. Mutations clear this state;
        // every action revalidates the full scope again before use.
        let Some(f) = v.external.followup.as_ref().filter(|f| {
            Some(f.scope.binding) == v.binding.as_ref().map(Binding::cache_id)
                && Some(f.scope.group) == v.chosen_archive_group
                && v.binding.as_ref().map(Binding::selected_groups).unwrap_or_default() == f.scope.selected_groups
                && v.install_root.as_ref() == Some(&f.scope.target)
        }) else {
            return box_;
        };
        box_ = box_.child(muted(if f.scan_error {
            t.extraction_scan_hint
        } else if f.choices.is_empty() {
            if f.dispatch == Dispatch::Requested {
                t.extraction_waiting
            } else {
                t.extraction_ready
            }
        } else {
            t.extraction_choose_hint
        }));
        for (i, c) in f.choices.iter().enumerate() {
            let (source, relative) = if let Ok(p) = c.folder.strip_prefix("volumes") {
                (t.extraction_source_volumes, p)
            } else {
                (
                    t.extraction_source_output,
                    c.folder.strip_prefix("result").unwrap_or(&c.folder),
                )
            };
            let name = if relative.as_os_str().is_empty() {
                format!("{source} / {}", t.extraction_flat)
            } else {
                format!("{source} / {}", relative.display())
            };
            let entry = c
                .executables
                .iter()
                .take(3)
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>()
                .join(", ");
            let selected = f.selected == Some(i);
            let expected = c.clone();
            let button = Button::new(("external-candidate", i))
                .label(format!(
                    "{}{name} · {entry}",
                    if selected { "✓ " } else { "" }
                ))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this
                        .cloud_archive_view
                        .as_mut()
                        .and_then(|v| v.external.followup.as_mut())
                    {
                        f.selected = f.choices.iter().position(|c| c == &expected);
                        cx.notify();
                    }
                }));
            box_ = box_.child(if selected { button.primary() } else { button });
        }
        if !f.choices.is_empty() {
            let choice = f.selected.and_then(|i| f.choices.get(i)).cloned();
            box_ = box_.child(
                Button::new("external-import-result")
                    .primary()
                    .label(t.extraction_import)
                    .disabled(busy || choice.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(v) = this.cloud_archive_view.as_ref() else {
                            return;
                        };
                        let Some(f) = v
                            .external
                            .followup
                            .as_ref()
                            .filter(|f| Some(&f.scope) == Scope::current(v).as_ref())
                        else {
                            return;
                        };
                        if let Some(c) = choice
                            .clone()
                            .filter(|c| f.selected.and_then(|i| f.choices.get(i)) == Some(c))
                        {
                            this.confirm_suggestion(c, cx);
                        }
                    })),
            );
        }
        let shown_scope = f.scope.clone();
        let shown_workspace = Arc::downgrade(&f.workspace);
        let shown_generation = v.external.generation;
        let mut actions = row()
            .gap(px(theme::SPACE_SM))
            .flex_wrap()
            .child(
                Button::new("external-show-result")
                    .label(t.extraction_show)
                    .disabled(busy || !self.service_available("system.open"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.preview.sheet == Some(PreviewSheet::CloudArchive)
                            && cx.active_window().is_some()
                            && this.service_available("system.open")
                            && let Some(v) = this.cloud_archive_view.as_ref()
                            && !v.busy()
                            && matches!(v.result, Some(Notice::OpenOutside))
                            && v.external.generation == shown_generation
                            && Scope::still_bound(v)
                            && let Some(f) = v
                                .external
                                .followup
                                .as_ref()
                                .filter(|f| f.scope == shown_scope
                                    && Some(&f.scope) == Scope::current(v).as_ref()
                                    && std::sync::Weak::ptr_eq(&shown_workspace, &Arc::downgrade(&f.workspace)))
                            && let Ok(p) = f.browse_path()
                            && let Some(path) = p.to_str()
                        {
                            this.bridge.open(&v.container, path);
                        }
                    })),
            )
            .child(
                Button::new("external-choose-result")
                    .label(t.extracted_folder)
                    .disabled(busy || v.install_root.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.choose_external_folder(cx))),
            );
        if f.previous.is_some() {
            actions = actions.child(
                Button::new("external-show-previous")
                    .label(t.extraction_previous)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(v) = this.cloud_archive_view.as_mut()
                            && !v.busy()
                        {
                            let current = Scope::current(v);
                            if let Some(f) = v
                                .external
                                .followup
                                .as_mut()
                                .filter(|f| Some(&f.scope) == current.as_ref())
                                && let Some(previous) = f.previous.take()
                            {
                                f.previous = Some(std::mem::replace(&mut f.workspace, previous));
                                f.choices.clear();
                                f.picker = None;
                                f.selected = None;
                                f.dispatch = Dispatch::Unknown;
                                f.scan_error = false;
                                this.observe_external_results(cx);
                                cx.notify();
                            }
                        }
                    })),
            );
        }
        box_.child(actions)
    }
    pub(super) fn has_external_session(&self, v: &ArchiveView) -> bool {
        v.external.followup.as_ref().is_some_and(|f| {
            Some(f.scope.binding) == v.binding.as_ref().map(Binding::cache_id)
                && Some(f.scope.group) == v.chosen_archive_group
                && v.binding.as_ref().map(Binding::selected_groups).unwrap_or_default() == f.scope.selected_groups
                && v.install_root.as_ref() == Some(&f.scope.target)
        })
    }
}
#[cfg(test)]
mod tests {
    use super::{
        Arc, ArchiveSource, Binding, Foreground, Path, Provider, Scope, Sha256, Uuid, WhiskyApp,
        archive, binding_store, data_root, fs, io, Notice,
    };
    use archive::queue::{self, Cleanup, Phase};
    use gpui_kit::TestAppContext;
    use sha2::Digest;
    use std::ops::Range;
    struct Fake(
        Vec<u8>,
        Arc<std::sync::atomic::AtomicBool>,
        Arc<std::sync::atomic::AtomicBool>,
    );
    impl ArchiveSource for Fake {
        fn refresh(&self, o: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
            Ok(o.clone())
        }
        fn read_range(&self, _: &archive::RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
            self.2.store(true, std::sync::atomic::Ordering::Release);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(9);
            while !self.1.load(std::sync::atomic::Ordering::Acquire) {
                if std::time::Instant::now() > deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Ok(self.0[r.start as usize..r.end as usize].to_vec())
        }
    }
    #[test]
    fn sweep_preserves_all_bookmarked_attempts_before_sidebar_restore() {
        use archive::queue::{Cleanup, Job, Lease, Phase};
        use std::os::unix::fs::DirBuilderExt;
        let data = data_root().unwrap().join(Uuid::new_v4().to_string());
        fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
        let bytes = b"Rar!\x1a\x07\0fixture";
        let binding = Binding::new(vec![archive::RemoteObject {
            provider: Provider::GoogleDrive, account: "test".into(), drive: "drive".into(),
            item: "item".into(), revision: "1".into(), name: "game.rar".into(),
            length: bytes.len() as u64, sha256: Some(format!("{:x}", Sha256::digest(bytes))),
            quick_xor: None, parent_key: None,
        }]).unwrap();
        let key = "a".repeat(64);
        let mut job = Job::new(
            key.clone(), "Fixture".into(), None, data.clone(),
            archive::container_identity(&data).unwrap(),
            Some(archive::InstallApproval::capture(&data, &data).unwrap()),
            Cleanup::Ask, binding, None,
        ).unwrap();
        job.phase = Phase::AwaitingReview;
        job.group_entry = Some(0);
        let history = Scope::job_history(&job).unwrap().unwrap();
        let lease = Lease::acquire(&data, &key).unwrap();
        lease.save(&job).unwrap();
        let source = Fake(bytes.to_vec(), Arc::new(true.into()), Default::default());
        let batch = archive::download_group_with_progress(
            &data.join("downloads"), &job.binding, 0, &source, &Default::default(), |_| {},
        ).unwrap();
        let mut paths = Vec::new();
        for _ in 0..3 {
            let (entry, parts) = batch.external_inputs(0).unwrap();
            let ws = super::Workspace::prepare(&data, Uuid::new_v4(), entry, parts, &Default::default()).unwrap();
            if paths.len() < 2 {
                archive::remember_extraction(&data, &history, &ws).unwrap();
            }
            paths.push(ws.workspace_path().unwrap());
        }
        drop(batch);
        drop(lease);
        let report = super::super::sweep_extractions_at(&data, Default::default()).unwrap();
        assert_eq!(report.removed_dirs, 1);
        assert!(paths[0].exists() && paths[1].exists() && !paths[2].exists());
        assert_eq!(archive::extraction_history(&data, &history).unwrap().len(), 2);
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn preparation_grant_is_scoped_and_only_one_attempt_is_admitted() {
        let scope = Scope {
            view: Uuid::new_v4(),
            job: Uuid::new_v4(),
            work: Some(Uuid::new_v4()),
            key: "fixture".into(),
            binding: Uuid::new_v4(),
            group: 2,
            selected_groups: vec![],
            target: "/tmp/fixture".into(),
            target_node: (1, 2),
            container: "/tmp/bottle".into(),
            container_node: (1, 3),
        };
        let attempt = Uuid::new_v4();
        let mut t = Foreground {
            scope: scope.clone(),
            attempt: None,
        };
        assert!(!t.matches_attempt(Some(&scope), None));
        assert!(t.begin(attempt));
        assert!(!t.begin(Uuid::new_v4()));
        assert!(t.matches_attempt(Some(&scope), Some(attempt)));
        assert!(!t.matches_attempt(None, Some(attempt)));
        assert!(!t.matches_attempt(Some(&scope), Some(Uuid::new_v4())));
        let mut changed = scope.clone();
        changed.group = 1;
        assert!(!t.matches_attempt(Some(&changed), Some(attempt)));
        changed = scope.clone();
        changed.target_node = (1, 4);
        assert!(!t.matches_attempt(Some(&changed), Some(attempt)));
        changed = scope.clone();
        changed.view = Uuid::new_v4();
        assert!(!t.matches_attempt(Some(&changed), Some(attempt)));
    }
    #[gpui_kit::test]
    fn startup_finishes_cleanup_after_manual_output_removal(cx: &mut TestAppContext) {
        use archive::queue::{Cleanup, Job, Lease, Phase};
        cx.executor().allow_parking();
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_events, rx) = smol::channel::unbounded();
        let (bridge, drain) = crate::bridge::BridgeSupervisor::record_external_for_tests();
        let w = cx.add_window(|win, cx| WhiskyApp::new_with_bridge(win, cx, bridge, rx, false));
        let data = data_root().unwrap();
        let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        let container = data.join(Uuid::new_v4().to_string());
        fs::create_dir(&container).unwrap();
        let bytes = b"Rar!\x1a\x07\0fixture".to_vec();
        let binding = Binding::new(vec![archive::RemoteObject {
            provider: Provider::GoogleDrive, account: "test".into(), drive: "drive".into(),
            item: "item".into(), revision: "1".into(), name: "novel.rar".into(),
            length: bytes.len() as u64, sha256: Some(format!("{:x}", Sha256::digest(&bytes))),
            quick_xor: None, parent_key: None,
        }]).unwrap();
        binding_store().unwrap().save(&key, &binding).unwrap();
        let source = Fake(bytes, Arc::new(true.into()), Default::default());
        let batch = archive::download_group_with_progress(
            &data.join("downloads"), &binding, 0, &source, &Default::default(), |_| {},
        ).unwrap();
        let cache = batch.files()[0].clone();
        let (entry, parts) = batch.external_inputs(0).unwrap();
        let ws = super::Workspace::prepare(&data, Uuid::new_v4(), entry, parts, &Default::default()).unwrap();
        let shell = ws.workspace_path().unwrap();
        let game = shell.join("volumes/Game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game.exe"), b"MZgame").unwrap();
        let mut job = Job::new(key.clone(), "Fixture".into(), None, container.clone(),
            archive::container_identity(&container).unwrap(), None, Cleanup::Auto, binding, None).unwrap();
        job.phase = Phase::Complete;
        job.group_entry = Some(0);
        job.cleanup_pending = true;
        job.imported_output = Some(ws.capture_output(&game).unwrap());
        Lease::acquire(&data, &key).unwrap().save(&job).unwrap();
        ws.cleanup_verified_copies_after_success().unwrap();
        drop(ws);
        drop(batch);
        fs::remove_dir(shell.join("result")).unwrap();
        fs::remove_dir_all(&game).unwrap();
        for dir in [shell.clone(), shell.join("volumes")] {
            fs::write(dir.join(".DS_Store"), b"Finder").unwrap();
        }
        w.update(cx, |app, _, cx| {
            app.preview.toggles.insert("offline", false);
            app.cloud_library.task_scan_generation += 1;
            app.finish_archive_startup_scan(app.cloud_library.startup_generation,
                app.cloud_library.task_scan_generation, true, Some(vec![job]), cx);
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |app| {
            app.cloud_archive_view.as_ref().is_some_and(|v| v.busy())
                || !app.cloud_library.cleaning.is_empty()
        });
        assert!(!shell.exists());
        assert!(!cache.exists());
        assert!(!archive::queue::load(&data, &key).unwrap().unwrap().needs_cleanup());
        assert!(drain().is_empty());
    }

    #[gpui_kit::test]
    fn external_fallback_requires_click_and_never_launches_game(
        cx: &mut TestAppContext,
    ) {
        external_download_foreground_case(cx, false, false, Cleanup::Ask);
    }

    #[gpui_kit::test]
    fn focus_change_revokes_fallback_open_until_the_next_click(
        cx: &mut TestAppContext,
    ) {
        external_download_foreground_case(cx, true, false, Cleanup::Ask);
    }

    #[gpui_kit::test]
    fn completed_rar_opens_then_prepares_selected_output_during_same_volume_download(
        cx: &mut TestAppContext,
    ) {
        external_download_foreground_case(cx, false, true, Cleanup::Ask);
    }

    #[gpui_kit::test]
    fn registered_install_can_keep_verified_downloads(cx: &mut TestAppContext) {
        external_download_foreground_case(cx, false, true, Cleanup::Keep);
    }

    fn external_download_foreground_case(
        cx: &mut TestAppContext,
        leave_and_return: bool,
        other_inflight: bool,
        cleanup: Cleanup,
    ) {
        cx.executor().allow_parking();
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (events, rx) = smol::channel::unbounded();
        let (bridge, drain) = crate::bridge::BridgeSupervisor::record_external_for_tests();
        let w =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        let data = data_root().unwrap();
        let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        let container = data.join(Uuid::new_v4().to_string());
        fs::create_dir(&container).unwrap();
        let bytes = b"Rar!\x1a\x07\0fixture".to_vec();
        let binding = Binding::new(vec![archive::RemoteObject {
            provider: Provider::GoogleDrive,
            account: "test".into(),
            drive: "drive".into(),
            item: "item".into(),
            revision: "1".into(),
            name: "novel.rar".into(),
            length: bytes.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(&bytes))),
            quick_xor: None,
            parent_key: None,
        }])
        .unwrap();
        binding_store().unwrap().save(&key, &binding).unwrap();
        let held = if other_inflight {
            let held_key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
            let held_bytes = b"PK\x03\x04synthetic held transfer".to_vec();
            let held_binding = Binding::new(vec![archive::RemoteObject {
                item: "different-item".into(),
                name: "held.zip".into(),
                length: held_bytes.len() as u64,
                sha256: Some(format!("{:x}", Sha256::digest(&held_bytes))),
                ..binding.objects()[0].clone()
            }]).unwrap();
            binding_store().unwrap().save(&held_key, &held_binding).unwrap();
            let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
            w.update(cx, |app, _, cx| {
                assert_eq!(app.open_archive_view_mode(
                    "Held download".into(), held_key, container.to_str().unwrap().into(),
                    None, true, false, cx,
                ), super::OpenOutcome::Opened);
            }).unwrap();
            crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
            w.update(cx, |app, _, cx| {
                app.enqueue_parallel_download(Arc::new(Fake(held_bytes, release.clone(), started.clone())), cx);
            }).unwrap();
            // Reaching the range proves the actual worker has taken its reservation.
            crate::saves::await_save_worker(cx, w, |_| !started.load(std::sync::atomic::Ordering::Acquire));
            Some(release)
        } else {
            None
        };
        w.update(cx, |app, win, cx| {
            win.activate_window();
            app.bridge_status = crate::bridge::BridgeStatus::Connected {
                helper: "synthetic".into(),
                version: "1".into(),
                methods: 1,
            };
            app.service_methods.insert("system.open".into());
            app.open_archive_view_mode(
                "Synthetic novel".into(),
                key,
                container.to_str().unwrap().into(),
                None,
                true,
                false,
                cx,
            )
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
        let release = Arc::new(std::sync::atomic::AtomicBool::new(!leave_and_return));
        w.update(cx, |app, _, cx| {
            let id = app.cloud_archive_view.as_ref().unwrap().id;
            assert_eq!(app.cloud_archive_view.as_ref().unwrap().cleanup_pref, Cleanup::Ask);
            app.set_archive_cleanup(id, cleanup, cx);
            let v = app.cloud_archive_view.as_mut().unwrap();
            v.foreground_install_intent = !other_inflight;
            app.enqueue_parallel_download(Arc::new(Fake(bytes, release.clone(), Default::default())), cx);
            if leave_and_return {
                let id = app.cloud_archive_view.as_ref().unwrap().worker.unwrap();
                assert!(app.has_foreground_archive_intent(id));
                app.open_preview_sheet(crate::state::PreviewSheet::CloudArchiveShelf, cx);
                assert!(app.has_foreground_archive_intent(id));
                app.preview_back(cx);
                let v = app.cloud_archive_view.as_ref().unwrap();
                assert_eq!(v.worker, Some(id));
                assert!(app.has_foreground_archive_intent(id));
            }
        })
        .unwrap();
        release.store(true, std::sync::atomic::Ordering::Release);
        crate::saves::await_save_worker(cx, w, |a| {
            let v = a.cloud_archive_view.as_ref().unwrap();
            v.busy() || v.batch.is_none()
        });
        assert!(drain().is_empty(), "a verified download or managed preparation must never open an app");
        w.update(cx, |a, _, cx| {
            // This fixture tests dispatch, independently of whether its test
            // binary has a bundled decoder. Invalid or cancelled attempts
            // cannot open an external application.
            for notice in [Notice::ManagedInvalid, Notice::ManagedCancelled, Notice::ManagedDecode,
                Notice::ManagedManifest, Notice::ManagedAccess, Notice::ManagedLocation, Notice::ManagedNoExe] {
                a.cloud_archive_view.as_mut().unwrap().result = Some(notice);
                assert!(a.cloud_archive_view.as_ref().unwrap().can_retry_extraction());
                a.start_external(0, cx);
                assert!(!a.cloud_archive_view.as_ref().unwrap().busy());
                assert!(a.cloud_archive_view.as_ref().unwrap().external.followup.is_none());
                assert!(drain().is_empty());
            }
            // Model the helper reporting Unsupported (including an absent
            // bundled helper); only an explicit click can open this batch.
            a.cloud_archive_view.as_mut().unwrap().result = Some(Notice::OpenOutside);
            assert!(drain().is_empty());
        }).unwrap();
        if leave_and_return {
            w.update(cx, |a, _, cx| {
                let v = a.cloud_archive_view.as_ref().unwrap();
                assert!(v.external.followup.is_none() && v.prepared.is_none());
                a.start_external(0, cx);
                // Revoke focus before the async local-copy callback can deliver an
                // OS-open request. The correctly prepared files are still usable.
                a.revoke_window_focus_intent();
            })
            .unwrap();
            crate::saves::await_save_worker(cx, w, |a| {
                let v = a.cloud_archive_view.as_ref().unwrap();
                v.busy() || v.external.followup.is_none()
            });
            assert!(drain().is_empty());
            w.update(cx, |a, _, cx| {
                let v = a.cloud_archive_view.as_ref().unwrap();
                let before = v.external.followup.as_ref().unwrap().workspace.clone();
                let verified_path = before.dispatch_path().unwrap();
                assert_eq!(
                    v.external.followup.as_ref().unwrap().dispatch,
                    super::Dispatch::NeverSent
                );
                a.start_external(0, cx);
                let v = a.cloud_archive_view.as_ref().unwrap();
                let followup = v.external.followup.as_ref().unwrap();
                assert!(Arc::ptr_eq(&before, &followup.workspace));
                assert!(!v.busy() && followup.previous.is_none());
                assert_eq!(followup.dispatch, super::Dispatch::Requested);
                assert_eq!(drain(), [verified_path.to_str().unwrap()]);
                assert!(drain().is_empty());
            })
            .unwrap();
            return;
        }
        w.update(cx, |a, _, cx| {
            if held.is_some() { assert!(a.download_registry.is_active()); }
            a.start_external(0, cx);
            assert!(matches!(
                a.cloud_archive_view.as_ref().unwrap().activity,
                Some(super::ArchiveActivity::PreparingExternal)
            ));
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |a| {
            let v = a.cloud_archive_view.as_ref().unwrap();
            v.busy() || v.external.followup.is_none()
        });
        let opened = drain();
        assert_eq!(opened.len(), 1);
        let p = Path::new(&opened[0]);
        assert!(p.starts_with(&data));
        assert_eq!(p.file_name().unwrap(), "novel.rar");
        assert_eq!(p.parent().unwrap().file_name().unwrap(), "volumes");
        if let Some(held) = held {
            let got = p.parent().unwrap().join("extracted.exe");
            fs::write(&got, b"MZsynthetic selected game").unwrap();
            w.update(cx, |app, _, cx| {
                assert!(app.download_registry.is_active());
                let v = app.cloud_archive_view.as_mut().unwrap();
                assert!(v.prepared.is_none(), "opening is not installation");
                let target = v.install_root.as_ref().unwrap();
                assert_eq!(archive::container_identity(target).unwrap().0, archive::container_identity(&data).unwrap().0);
                let followup = v.external.followup.as_mut().unwrap();
                followup.choices = followup.workspace.candidates().unwrap();
                followup.selected = Some(0);
                let choice = followup.choices[0].clone();
                app.confirm_suggestion(choice, cx);
            }).unwrap();
            crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
            w.update(cx, |app, _, _| {
                assert!(app.download_registry.is_active());
                let v = app.cloud_archive_view.as_ref().unwrap();
                assert_eq!(v.prepared.as_ref().unwrap().entrypoints(), &[std::path::PathBuf::from("extracted.exe")]);
                assert!(got.is_file(), "the original selected output stays untouched");
            }).unwrap();
            let (installed, cache) = w.update(cx, |app, _, cx| {
                let v = app.cloud_archive_view.as_mut().unwrap();
                let stage = v.prepared.take().unwrap();
                let (tx, output) = v.prepared_output.take().unwrap();
                assert_eq!(tx, stage.transaction_id());
                let committed = stage.try_commit(&format!("Synthetic-{}",v.id), Path::new("extracted.exe")).unwrap();
                let installed = committed.directory().join("extracted.exe");
                let cache = v.batch.as_ref().unwrap().files()[0].clone();
                v.committed = Some(committed);
                v.durable.as_mut().unwrap().update(|j| {
                    j.imported_output = Some(output);
                    assert_eq!(j.cleanup, cleanup);
                    j.transition(archive::queue::Phase::Installing)
                }).unwrap();
                let request = Uuid::new_v4();
                v.registration.sent(request);
                app.archive_registration_result(request, true, None, cx);
                (installed, cache)
            }).unwrap();
            crate::saves::await_save_worker(cx, w, |a| {
                a.cloud_archive_view.as_ref().unwrap().busy() || !a.cloud_library.cleaning.is_empty()
            });
            assert_eq!(fs::read(&installed).unwrap(), b"MZsynthetic selected game");
            assert_eq!(fs::read(&got).unwrap(), b"MZsynthetic selected game");
            assert!(cache.is_file() && p.is_file());
            w.update(cx, |app, _, cx| {
                let v = app.cloud_archive_view.as_ref().unwrap();
                let job = queue::load(&data, &v.key).unwrap().unwrap();
                assert_eq!(job.phase, Phase::Complete);
                assert_eq!(job.cleanup, cleanup);
                assert_eq!(job.needs_cleanup(), cleanup == Cleanup::Ask);
                assert_eq!(v.cleanup_choice, cleanup == Cleanup::Ask);
                if cleanup == Cleanup::Ask {
                    app.clean_archive_download(cx);
                }
            }).unwrap();
            if cleanup == Cleanup::Keep {
                held.store(true, std::sync::atomic::Ordering::Release);
                crate::saves::await_save_worker(cx, w, |a| a.download_registry.is_active());
                return;
            }
            crate::saves::await_save_worker(cx, w, |a| !a.cloud_library.cleaning.is_empty());
            assert_eq!(fs::read(installed).unwrap(), b"MZsynthetic selected game");
            assert!(!got.exists(), "extracted duplicate");
            assert!(!p.exists(), "private archive");
            assert!(!cache.exists(), "download cache");
            assert!(!p.parent().unwrap().parent().unwrap().exists(), "workspace shell");
            w.update(cx, |app, _, _| {
                let v = app.cloud_archive_view.as_ref().unwrap();
                let job = archive::queue::load(&data, &v.key).unwrap().unwrap();
                assert!(!job.cleanup_pending && job.imported_output.is_none());
            }).unwrap();
            held.store(true, std::sync::atomic::Ordering::Release);
            crate::saves::await_save_worker(cx, w, |a| a.download_registry.is_active());
            return;
        }
        w.update(cx, |app, _, cx| {
            assert!(app.cloud_archive_view.as_ref().unwrap().activity.is_none());
            assert!(app.cloud_archive_view.as_ref().unwrap().prepared.is_none());
            assert!(drain().is_empty());
        })
        .unwrap();
        let prior = p.parent().unwrap().join("extracted.exe");
        fs::write(&prior, b"MZprevious output").unwrap();
        w.update(cx, |app, _, cx| app.start_external(0, cx))
            .unwrap();
        crate::saves::await_save_worker(cx, w, |a| {
            let v = a.cloud_archive_view.as_ref().unwrap();
            v.busy() || v.external.followup.as_ref().unwrap().previous.is_none()
        });
        let reopened = drain();
        assert_eq!(reopened.len(), 1);
        let fresh = Path::new(&reopened[0]);
        assert_ne!(fresh.parent(), p.parent());
        assert_eq!(fresh.file_name().unwrap(), "novel.rar");
        assert_eq!(fs::read(fresh).unwrap(), fs::read(p).unwrap());
        assert!(
            fresh
                .with_file_name("extracted.exe")
                .symlink_metadata()
                .is_err()
        );
        assert_eq!(fs::read(&prior).unwrap(), b"MZprevious output");
        let cache = w.update(cx, |app, _, cx| {
            let v = app.cloud_archive_view.as_ref().unwrap();
            let cache = v.batch.as_ref().unwrap().files()[0].clone();
            app.unlink_source(cx);
            let token = app.cloud_archive_view.as_ref().unwrap().unlink_prompt.unwrap().0;
            app.answer_unlink(token, true, cx);
            cache
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
        assert!(!cache.exists());
        assert!(!prior.exists());
        for archive in [p, fresh] {
            assert!(!archive.parent().unwrap().parent().unwrap().exists());
        }
        assert!(container.is_dir());
        drop(events);
    }
}
