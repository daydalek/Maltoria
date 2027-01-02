use super::{
    library::Key,
    removal::{BackupTicket, RecoveryCard, RemovalStage, RemovalTarget},
    *,
};
use crate::{model::Game, saves::GameKey};
use maltoria_saves::{GameIdentity, archive_install::local_removal::physical_removal_available};

pub(super) struct RemovePrompt {
    pub(super) id: Uuid,
    selection: RemoveSelection,
    title: Option<String>,
    intent: Option<Uuid>,
}

enum RemoveSelection {
    Cards(BTreeSet<Key>),
    Shelf(ShelfRemoval),
}

#[derive(Clone)]
pub(super) struct ShelfRemoval {
    pub(super) work: Uuid,
    container: String,
    registered: bool,
}

impl ShelfRemoval {
    pub(super) fn matches(&self, work: &CloudWork) -> bool {
        work.id == self.work && work.container == self.container && work.registered == self.registered
    }
}

#[derive(Clone)]
enum RemovalLocation {
    Modal(Uuid),
    Shelf(RecoveryCard),
}

fn same_reviewed_card(reviewed: Option<&RecoveryCard>, current: &RecoveryCard) -> bool {
    reviewed == Some(current)
}

pub(super) fn shared_exclusion_conflicts<'a>(
    selected: &BTreeSet<Key>,
    game: &Game,
    rows: impl Iterator<Item = &'a Game>,
) -> BTreeSet<String> {
    let Some(path) = game.game_directory() else {
        return BTreeSet::new();
    };
    rows.filter(|other| other.container == game.container && !selected.contains(&key(other)))
        .filter(|other| other.game_directory().as_ref() == Some(&path))
        .map(|other| other.title.clone())
        .collect()
}

fn shares_unselected_exclusion_folder<'a>(
    selected: &BTreeSet<Key>,
    game: &Game,
    rows: impl Iterator<Item = &'a Game>,
) -> bool {
    !shared_exclusion_conflicts(selected, game, rows).is_empty()
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn folder_exclusion_does_not_hide_an_unselected_entry_in_the_same_bottle() {
    let game = Game {
        id: "folder:chosen".into(),
        container: "/var/example/bottle-a".into(),
        game_directory: Some("/var/example/library/shared".into()),
        ..Default::default()
    };
    let peer = Game {
        id: "pinned:sibling".into(),
        ..game.clone()
    };
    let foreign = Game {
        container: "/var/example/bottle-b".into(),
        ..peer.clone()
    };
    let one = [key(&game)].into();
    assert!(shares_unselected_exclusion_folder(
        &one,
        &game,
        [&peer, &foreign].into_iter()
    ));
    assert!(!shares_unselected_exclusion_folder(
        &one,
        &game,
        [&foreign].into_iter()
    ));
    let both = [key(&game), key(&peer)].into();
    assert!(!shares_unselected_exclusion_folder(
        &both,
        &game,
        [&peer, &foreign].into_iter()
    ));
}

impl WhiskyApp {
    pub(crate) fn has_cloud_remove_menu(&self, game: &Game) -> bool {
        cloud_id(game).is_some() || self.cloud_library.remove_hints.contains(&key(game))
    }

    pub(super) fn refresh_cloud_remove_hints(&mut self, cx: &mut Context<Self>) {
        if self.demo || cfg!(test) {
            return;
        }
        self.cloud_library.remove_hint_generation =
            self.cloud_library.remove_hint_generation.wrapping_add(1);
        let generation = self.cloud_library.remove_hint_generation;
        let work = cx.background_executor().spawn(async {
            smol::unblock(move || -> io::Result<Vec<(Uuid, String, String)>> {
                let registered: BTreeSet<_> = load_archive_shelf()?
                    .into_iter()
                    .filter(|w| w.registered)
                    .map(|w| (w.id, w.container))
                    .collect();
                Ok(archive::ownership::registered_entry_hints(&data_root()?)?
                    .into_iter()
                    .filter(|(work, container, _)| registered.contains(&(*work, container.clone())))
                    .collect())
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let hints = work.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this.cloud_library.remove_hint_generation == generation {
                    this.cloud_library.remove_hints = hints.iter()
                        .map(|(_, container, entry)| (container.clone(), entry.clone()))
                        .collect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn remove_cards(&mut self, keys: BTreeSet<Key>, cx: &mut Context<Self>) {
        if keys.is_empty()
            || self.preview.sheet == Some(PreviewSheet::CloudRemove)
            || !self.cancel_cloud_remove()
        {
            return;
        }
        let mut entries = self.games().iter().filter(|g| keys.contains(&key(g)));
        let Some(first) = entries.next() else { return };
        let one = keys.len() == 1;
        let title = one.then(|| first.title.clone());
        let cloud = cloud_id(first).is_some() || entries.any(|g| cloud_id(g).is_some());
        let known_cloud = keys
            .iter()
            .any(|key| self.cloud_library.remove_hints.contains(key));
        if cloud || (!one && known_cloud) {
            self.open_cloud_remove(keys, title, None, cx);
        } else if one && !self.demo {
            let identity = GameKey {
                container: first.container.clone(),
                id: first.id.clone(),
            };
            let request = Uuid::new_v4();
            let sheet = self.preview.sheet.clone();
            let generation = self.preview_sheet_generation;
            self.cloud_library.remove_pending = Some(request);
            self.resolve_archive_removal_target(identity, cx, move |this, target, cx| {
                if this.cloud_library.remove_pending != Some(request) {
                    return;
                }
                this.cloud_library.remove_pending = None;
                if this.preview.sheet != sheet || this.preview_sheet_generation != generation {
                    return;
                }
                this.open_cloud_remove(keys, title, target, cx);
            });
        } else {
            // No mass local uninstall, even when all selected rows came from cloud.
            self.open_cloud_remove(keys, title, None, cx);
        }
    }

    fn open_cloud_remove(
        &mut self,
        keys: BTreeSet<Key>,
        title: Option<String>,
        target: Option<RemovalTarget>,
        cx: &mut Context<Self>,
    ) {
        self.review_cloud_removal(RemoveSelection::Cards(keys), title, target, cx);
    }

    pub(super) fn review_shelf_unlink(&mut self, work: Uuid, cx: &mut Context<Self>) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchiveShelf) {
            return;
        }
        let Some(row) = self.cloud_archive_shelf.as_ref()
            .filter(|shelf| shelf.manage && !shelf.failed && !shelf.migration.occupied())
            .and_then(|shelf| shelf.works.iter().find(|row| row.id == work))
        else {
            return;
        };
        let selection = ShelfRemoval {
            work,
            container: row.container.clone(),
            registered: row.registered,
        };
        let title = row.title.clone();
        if !self.cancel_cloud_remove() {
            return;
        }
        // A shelf removal only detaches the selected Work. It never acts on
        // a local catalogue entry or offers physical uninstall.
        self.review_cloud_removal(RemoveSelection::Shelf(selection), Some(title), None, cx);
    }

    fn review_cloud_removal(
        &mut self,
        selection: RemoveSelection,
        title: Option<String>,
        target: Option<RemovalTarget>,
        cx: &mut Context<Self>,
    ) {
        let intent = target.map(|target| self.cloud_library.removal.open(target));
        self.cloud_library.remove_prompt = Some(RemovePrompt {
            id: Uuid::new_v4(),
            selection,
            title,
            intent,
        });
        self.open_preview_sheet(PreviewSheet::CloudRemove, cx);
    }

    pub(super) fn keep_cloud_removal_files(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(prompt) = self
            .cloud_library
            .remove_prompt
            .as_ref()
            .filter(|p| p.id == id)
        else {
            return;
        };
        if self.preview.sheet != Some(PreviewSheet::CloudRemove)
            || self.cloud_library.removal.get().is_some_and(|intent| {
                intent.stage != RemovalStage::Choice
                    && !(intent.stage == RemovalStage::Failed && intent.recovery_path.is_none())
            })
        {
            return;
        }
        let selected = match &prompt.selection {
            RemoveSelection::Shelf(reviewed) => {
                let reviewed = reviewed.clone();
                if self.unlink_shelf_work(&reviewed, cx) {
                    self.preview_back(cx);
                }
                return;
            }
            RemoveSelection::Cards(keys) => keys.clone(),
        };
        // The helper excludes a folder, not an individual executable entry.
        // Never promise to remove only the selected acknowledged cloud card
        // when that command also affects an unselected entry in the bottle.
        let mut conflicts = BTreeSet::new();
        for g in self
            .games()
            .iter()
            .filter(|g| selected.contains(&key(g)) && cloud_id(g).is_none())
        {
            conflicts.extend(shared_exclusion_conflicts(
                &selected,
                g,
                self.bottle_entries
                    .get(&g.container)
                    .into_iter()
                    .flatten()
                    .chain(self.games()),
            ));
        }
        if !conflicts.is_empty() {
            let names = conflicts.into_iter().collect::<Vec<_>>().join(", ");
            self.show_warning_notice(format!("{} ({names})", s().cloud_remove.shared_folder), cx);
            return;
        }
        if self.remove_cards_keep_only(selected, cx) {
            self.preview_back(cx);
        }
    }

    pub(crate) fn cloud_remove_running(&self) -> bool {
        self
            .cloud_library
            .removal
            .get()
            .is_some_and(|intent| intent.stage == RemovalStage::Running)
    }

    pub(crate) fn cancel_cloud_remove(&mut self) -> bool {
        if self.cloud_remove_running() {
            return false;
        }
        self.abandon_removal_save_page();
        self.cloud_library.removal.cancel();
        self.cloud_library.remove_prompt = None;
        self.cloud_library.remove_pending = None;
        self.cloud_library.removal_recovery_choice = None;
        true
    }

    pub(crate) fn back_from_cloud_remove(&mut self) -> bool {
        if self.preview.sheet == Some(PreviewSheet::CloudArchiveShelf) {
            self.cloud_library.removal_recovery_choice = None;
        }
        if self.preview.sheet == Some(PreviewSheet::CloudRemove) {
            return self.cancel_cloud_remove();
        }
        if matches!(self.preview.sheet, Some(PreviewSheet::Saves(_)))
            && let Some(intent) = self.abandon_removal_save_page()
        {
            self.cloud_library.removal.back_to_backup_choice(intent);
        }
        true
    }

    fn open_cloud_remove_backup(&mut self, intent: Uuid, cx: &mut Context<Self>) {
        if !self.cloud_remove_is_current(intent) {
            return;
        }
        let Some(exact) = self
            .cloud_library
            .removal
            .get()
            .map(|flow| flow.target.key.clone())
        else {
            return;
        };
        let mut candidates = self
            .games()
            .iter()
            .filter(|game| game.container == exact.container && game.id == exact.id);
        if candidates.next().is_none() {
            self.show_notice(s().cloud_remove.backup_unavailable, cx);
            return;
        }
        if candidates.next().is_some() || !self.cloud_library.removal.start_backup(intent, &exact) {
            return;
        }
        self.open_preview_sheet(PreviewSheet::Saves(exact.clone()), cx);
        if !self.attach_removal_save_page(intent, &exact) {
            self.cloud_library.removal.back_to_backup_choice(intent);
            self.preview_back(cx);
            self.show_notice(s().cloud_remove.backup_unavailable, cx);
        }
    }

    pub(super) fn cloud_remove_is_current(&self, intent: Uuid) -> bool {
        self.preview.sheet == Some(PreviewSheet::CloudRemove)
            && self
                .cloud_library
                .remove_prompt
                .as_ref()
                .and_then(|p| p.intent)
                == Some(intent)
    }

    pub(crate) fn bind_cloud_remove_backup_page(
        &mut self,
        intent: Uuid,
        key: &GameKey,
        page: &str,
    ) -> bool {
        self.preview.sheet_history.last() == Some(&PreviewSheet::CloudRemove)
            && self
                .cloud_library
                .removal
                .bind_backup_page(intent, key, page)
    }

    pub(crate) fn permit_cloud_remove_backup(
        &mut self,
        intent: Uuid,
        key: &GameKey,
        page: &str,
        identity: &GameIdentity,
    ) -> Option<BackupTicket> {
        if !self.is_removal_save_page(key, page)
            || self.preview.sheet_history.last() != Some(&PreviewSheet::CloudRemove)
            || self
                .cloud_library
                .remove_prompt
                .as_ref()
                .and_then(|p| p.intent)
                != Some(intent)
            || self
                .runtime
                .entry(&key.id)
                .is_some_and(|e| e.state.is_active())
        {
            return None;
        }
        self.cloud_library
            .removal
            .permit_backup(intent, key, page, identity)
    }

    pub(crate) fn complete_cloud_remove_backup(
        &mut self,
        ticket: BackupTicket,
        key: &GameKey,
        page: &str,
        receipt: Option<crate::saves::RemovalBackupReceipt>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.preview.sheet, Some(PreviewSheet::Saves(_)))
            || self.preview.sheet_history.last() != Some(&PreviewSheet::CloudRemove)
            || !self.is_removal_save_page(key, page)
        {
            self.cloud_library.removal.abandon_backup(&ticket);
            return;
        }
        let Some(receipt) = receipt else {
            self.cloud_library.removal.abandon_backup(&ticket);
            return;
        };
        if self
            .cloud_library
            .removal
            .complete_backup(ticket, key, page, receipt)
        {
            // Return to the same flow but do not opt in to removal.
            self.abandon_removal_save_page();
            self.preview_back(cx);
        } else {
            self.show_notice(s().cloud_remove.backup_unavailable, cx);
        }
    }

    fn removal_location_controls(
        &self,
        id: &str,
        request: RemovalLocation,
        cx: &Context<Self>,
    ) -> Div {
        let t = &s().cloud_remove;
        let reveal = request.clone();
        row()
            .gap(px(theme::SPACE_SM))
            .flex_wrap()
            .child(
                Button::new(format!("{id}:reveal"))
                    .small()
                    .ghost()
                    .label(t.reveal_folder)
                    .disabled(!self.service_available("system.reveal"))
                    .on_click(cx.listener(move |this, _, _, cx| match &reveal {
                        RemovalLocation::Shelf(card) => {
                            this.reveal_archive_recovery(card.clone(), cx)
                        }
                        RemovalLocation::Modal(id) => {
                            this.open_checked_removal_modal_location(*id, false, cx)
                        }
                    })),
            )
            .child(
                Button::new(format!("{id}:copy"))
                    .small()
                    .ghost()
                    .label(t.copy_folder_path)
                    .on_click(cx.listener(move |this, _, _, cx| match &request {
                        RemovalLocation::Shelf(card) => {
                            this.copy_archive_recovery_path(card.clone(), cx)
                        }
                        RemovalLocation::Modal(id) => {
                            this.open_checked_removal_modal_location(*id, true, cx)
                        }
                    })),
            )
    }

    pub(super) fn archive_removal_recovery_panel(&self, cx: &Context<Self>) -> Option<Div> {
        if self.cloud_library.removal_recoveries.is_empty() {
            return None;
        }
        let t = &s().cloud_remove;
        let mut group = col().gap(px(theme::SPACE_MD));
        let mut retained = col().gap(px(theme::SPACE_MD));
        let mut show_pending = false;
        let mut show_retained = false;
        for task in &self.cloud_library.removal_recoveries {
            let id = (task.work, task.transaction, task.attempt);
            let control_id = format!("cloud-remove:{}:{}:{}", id.0, id.1, id.2);
            let expanded =
                same_reviewed_card(self.cloud_library.removal_recovery_choice.as_ref(), task);
            let staged = task.recovery.is_some();
            let busy = self.cloud_library.removal_recovery_busy;
            let path_row = |title: &str, path: &Path| {
                col()
                    .gap(px(theme::SPACE_XS))
                    .child(muted(title.to_owned()))
                    .child(
                        div()
                            .font_family("monospace")
                            .child(path.display().to_string()),
                    )
            };
            let review = task.clone();
            let confirm = task.clone();
            let row = col()
                .gap(px(theme::SPACE_MD))
                .p(px(theme::SPACE_MD))
                .rounded(px(theme::RADIUS_SM))
                .border_1()
                .border_color(rgba(theme::card_border()))
                .bg(rgba(theme::card_bg_subtle()))
                .child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(task.title.clone()),
                        )
                        .when(!task.retained, |d| {
                            d.child(
                                Button::new(format!("{control_id}:review"))
                                    .small()
                                    .disabled(busy.is_some())
                                    .label(if expanded {
                                        s().common.cancel
                                    } else {
                                        t.review_recovery
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.preview.sheet
                                            != Some(PreviewSheet::CloudArchiveShelf)
                                            || this.cloud_library.removal_recovery_busy.is_some()
                                            || !this
                                                .cloud_library
                                                .removal_recoveries
                                                .contains(&review)
                                        {
                                            return;
                                        }
                                        this.cloud_library.removal_recovery_choice =
                                            (!same_reviewed_card(
                                                this.cloud_library.removal_recovery_choice.as_ref(),
                                                &review,
                                            ))
                                            .then(|| review.clone());
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .when(expanded || task.retained, |d| {
                    d.when(!task.retained, |d| {
                        d.child(muted(if staged {
                            t.recovery_moved
                        } else {
                            t.recovery_unmoved
                        }))
                        .child(path_row(t.original_path, &task.original))
                    })
                    .when_some(task.recovery.as_ref(), |d, path| {
                        d.child(path_row(t.recovery_path, path)).child(
                            self.removal_location_controls(
                                &control_id,
                                RemovalLocation::Shelf(task.clone()),
                                cx,
                            ),
                        )
                    })
                    .when(!task.retained, |d| {
                        d.child(
                            row().justify_end().child(
                                Button::new(format!("{control_id}:confirm"))
                                    .small()
                                    .primary()
                                    .disabled(busy.is_some())
                                    .label(if busy == Some(id) {
                                        s().common.processing
                                    } else if staged {
                                        t.recovery_finish
                                    } else {
                                        t.recovery_keep
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.preview.sheet
                                            == Some(PreviewSheet::CloudArchiveShelf)
                                            && same_reviewed_card(
                                                this.cloud_library.removal_recovery_choice.as_ref(),
                                                &confirm,
                                            )
                                            && this.cloud_library.removal_recovery_busy.is_none()
                                            && this
                                                .cloud_library
                                                .removal_recoveries
                                                .contains(&confirm)
                                        {
                                            this.recover_archive_removal(confirm.clone(), cx);
                                        }
                                    })),
                            ),
                        )
                    })
                });
            if task.retained {
                show_retained = true;
                retained = retained.child(row);
            } else {
                show_pending = true;
                group = group.child(row);
            }
        }
        Some(
            col()
                .gap(px(theme::SPACE_MD))
                .when(show_pending, |d| {
                    d.child(section_card(t.interrupted_title, None, group))
                })
                .when(show_retained, |d| {
                    d.child(section_card(
                        t.retained_title,
                        Some(t.retained_disk.into()),
                        retained,
                    ))
                }),
        )
    }

    fn open_cloud_keep_save_page(&mut self, intent: Uuid, cx: &mut Context<Self>) {
        if !self.cloud_remove_is_current(intent) {
            return;
        }
        let Some(owned) = self
            .cloud_library
            .removal
            .get()
            .filter(|flow| flow.id == intent && flow.stage == RemovalStage::Choice)
        else {
            return;
        };
        let exact = owned.target.key.clone();
        let mut rows = self.games().iter().filter(|game| {
            game.container == exact.container && game.id == exact.id
        });
        if rows.next().is_some() && rows.next().is_none() {
            // This is the normal saves page, not a removal continuation.
            self.open_preview_sheet(PreviewSheet::Saves(exact), cx);
        }
    }

    pub(crate) fn cloud_remove_sheet(&self, cx: &Context<Self>) -> AnyElement {
        let Some(prompt) = self.cloud_library.remove_prompt.as_ref() else {
            return div().into_any_element();
        };
        let t = &s().cloud_remove;
        let flow = self
            .cloud_library
            .removal
            .get()
            .filter(|f| Some(f.id) == prompt.intent);
        let stage = flow.map_or(RemovalStage::Choice, |i| i.stage);
        let dialog = prompt.id;
        let can_move = physical_removal_available();
        let retained = flow.is_some_and(|f| f.recovery_path.is_some());
        let token = prompt.intent;
        let shelf = match &prompt.selection {
            RemoveSelection::Shelf(reviewed) => Some(reviewed),
            RemoveSelection::Cards(_) => None,
        };
        let cloud_only = match &prompt.selection {
            RemoveSelection::Shelf(reviewed) => !reviewed.registered,
            RemoveSelection::Cards(keys) => {
                !keys.is_empty()
                    && keys.iter().all(|selected| {
                        self.games()
                            .iter()
                            .find(|g| &key(g) == selected)
                            .is_some_and(|g| cloud_id(g).is_some())
                    })
            }
        };
        let title = prompt
            .title
            .clone()
            .unwrap_or_else(|| t.multiple.to_string());
        let description = match stage {
            RemovalStage::Choice if shelf.is_some_and(|reviewed| reviewed.registered) => {
                t.shelf_link_detail
            }
            RemovalStage::Choice if cloud_only => t.cloud_only_detail,
            RemovalStage::Choice => t.keep_detail,
            RemovalStage::BackupChoice => t.backup_detail,
            RemovalStage::BackingUp => t.backup_banner,
            RemovalStage::Confirm if flow.is_some_and(|f| f.backed_up()) => t.confirm_backed_up,
            RemovalStage::Confirm => t.confirm_no_backup,
            RemovalStage::Running => t.moving,
            RemovalStage::Failed if retained => t.failed_retained,
            RemovalStage::Failed => t.failed,
            RemovalStage::Finished => t.finished,
        };
        let body = col()
            .gap(px(theme::SPACE_MD))
            .p(px(theme::SPACE_3XL))
            .child(
                div()
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(muted(description))
            .when(can_move && stage == RemovalStage::Choice && token.is_none()
                && matches!(&prompt.selection, RemoveSelection::Cards(keys) if self.games().iter().any(|g| keys.contains(&key(g)) && cloud_id(g).is_none())), |d| {
                match &prompt.selection {
                    RemoveSelection::Cards(keys) => d.child(muted(if keys.len() == 1 {
                        t.ownership_unconfirmed
                    } else {
                        t.keep_only
                    })),
                    RemoveSelection::Shelf(_) => d,
                }
            })
            .when(retained, |d| d.child(muted(t.retained_disk)))
            .when(matches!(stage, RemovalStage::Confirm), |mut d| {
                if let Some(f) = flow {
                    d = d
                        .child(muted(f.target.path.display().to_string()).font_family("monospace"));
                }
                d
            })
            .when_some(
                flow.filter(|f| f.stage == RemovalStage::Choice || f.recovery_path.is_some()),
                |d, active| {
                    // Avoid showing an unchecked stored path as the live installation.
                    // The controls revalidate the owned inode before exposing its location.
                    d.child(self.removal_location_controls(
                        "cloud-remove-location",
                        RemovalLocation::Modal(active.id),
                        cx,
                    ))
                },
            );

        let mut actions = row()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(theme::SPACE_SM))
            .p(px(theme::SPACE_XL));
        if stage != RemovalStage::Running {
            actions = actions.child(
                Button::new("cloud-removal-cancel")
                    .ghost()
                    .label(
                        if stage == RemovalStage::Finished
                            || (stage == RemovalStage::Failed && retained)
                        {
                            s().common.done
                        } else {
                            s().common.cancel
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.preview_back(cx))),
            );
        }
        match (stage, token) {
            (RemovalStage::Choice, _) | (RemovalStage::Failed, _)
                if !flow.is_some_and(|f| f.recovery_path.is_some()) =>
            {
                if can_move && let Some(intent) = token {
                    actions = actions.child(
                        Button::new("cloud-remove-uninstall-choice")
                            .label(if stage == RemovalStage::Failed { s().common.retry } else { t.local_option })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if physical_removal_available()
                                    && this.cloud_remove_is_current(intent)
                                    && this.cloud_library.removal.choose_uninstall(intent)
                                {
                                    cx.notify();
                                }
                            })),
                    );
                }
                if !can_move && let (RemovalStage::Choice, Some(intent)) = (stage, token) {
                    actions = actions.child(
                        Button::new("cloud-remove-save-optional")
                            .label(t.view_saves)
                            .disabled(!self.service_available("library.saveContext"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_cloud_keep_save_page(intent, cx)
                            })),
                    );
                }
                actions = actions.child(
                    Button::new("cloud-remove-keep-files")
                        .when(stage == RemovalStage::Choice, |button| button.primary())
                        .label(if shelf.is_some_and(|reviewed| reviewed.registered) {
                            s().cloud_library.unlink
                        } else if cloud_only {
                            t.cloud_only_action
                        } else {
                            t.keep_action
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.keep_cloud_removal_files(dialog, cx)
                        })),
                );
            }
            (RemovalStage::BackupChoice, Some(intent)) if can_move => {
                actions = actions
                    .child(
                        Button::new("cloud-remove-no-backup")
                            .label(t.skip_backup)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.cloud_remove_is_current(intent)
                                    && this.cloud_library.removal.choose_skip(intent)
                                {
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("cloud-remove-back-up")
                            .primary()
                            .label(t.open_backup)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_cloud_remove_backup(intent, cx);
                            })),
                    );
            }
            (RemovalStage::Confirm, Some(intent)) if can_move => {
                actions = actions.child(
                    Button::new("cloud-remove-confirm")
                        .danger()
                        .label(t.confirm_action)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.cloud_remove_is_current(intent) {
                                if physical_removal_available() {
                                    this.confirm_archive_uninstall(intent, cx);
                                }
                            }
                        })),
                );
            }
            _ => {}
        }
        col()
            .size_full()
            .min_h_0()
            .child(self.flex_scroll("cloud-remove-scroll", body, cx))
            .child(actions)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeSet, Game, GameIdentity, GameKey, Path, PreviewSheet, RecoveryCard, RemovalStage,
        RemovalTarget, Uuid, key, same_reviewed_card, test_app_window,
    };
    use crate::saves::RemovalBackupReceipt;
    use gpui_kit::TestAppContext;

    fn target() -> (Game, RemovalTarget) {
        let container = "/test/cloud-remove/bottle".to_owned();
        let id = "pinned:fixture-entry".to_owned();
        let title = "Fixture".to_owned();
        (
            Game {
                container: container.clone(),
                id: id.clone(),
                title: title.clone(),
                ..Game::default()
            },
            RemovalTarget {
                work: Uuid::new_v4(),
                key: GameKey { container, id },
                title,
                path: Path::new("/test/cloud-remove/installation").to_owned(),
                transaction: Uuid::new_v4(),
            },
        )
    }

    fn fixture_receipt(game: GameIdentity) -> RemovalBackupReceipt {
        let path = std::env::temp_dir().canonicalize().unwrap();
        let location = maltoria_saves::Location {
            single_file: false,
            id: Uuid::new_v4().to_string(),
            root: "fixture".into(),
            relative: "fixture".into(),
            label: "Fixture".into(),
        };
        let source = maltoria_saves::Source {
            physical: path,
            location,
        };
        RemovalBackupReceipt {
            game,
            version: Uuid::new_v4().to_string(),
            proof: maltoria_saves::Repository::removal_source_proof(&[source]).unwrap(),
            manifest_digest: [1; 32],
            captured_at: std::time::Instant::now(),
        }
    }

    #[::core::prelude::v1::test]
    fn recovery_confirmation_does_not_apply_to_a_replacement_attempt_or_path() {
        let (_, target) = target();
        let reviewed = RecoveryCard {
            work: target.work,
            transaction: target.transaction,
            attempt: Uuid::new_v4(),
            title: target.title,
            container: target.key.container,
            original: target.path,
            recovery: Some(Path::new("/test/kept-location").into()),
            retained: false,
        };
        assert!(same_reviewed_card(Some(&reviewed), &reviewed));
        assert!(!same_reviewed_card(
            Some(&reviewed),
            &RecoveryCard {
                attempt: Uuid::new_v4(),
                ..reviewed.clone()
            }
        ));
        assert!(!same_reviewed_card(
            Some(&reviewed),
            &RecoveryCard {
                recovery: None,
                ..reviewed.clone()
            }
        ));
        assert!(!same_reviewed_card(
            Some(&reviewed),
            &RecoveryCard {
                retained: true,
                ..reviewed.clone()
            }
        ));
    }

    #[gpui_kit::test]
    fn clean_keep_files_route_has_no_backup_continuation_and_exact_menu_scope(
        cx: &mut TestAppContext,
    ) {
        let window = test_app_window(cx);
        window
            .update(cx, |app, _, cx| {
                let (g, target) = target();
                let unrelated = Game {
                    container: "/test/cloud-remove/other-bottle".into(),
                    id: g.id.clone(),
                    title: g.title.clone(),
                    ..Game::default()
                };
                assert!(!app.has_cloud_remove_menu(&g));
                app.cloud_library.remove_hints.insert(key(&g));
                assert!(app.has_cloud_remove_menu(&g));
                assert!(!app.has_cloud_remove_menu(&unrelated));
                let keys = BTreeSet::from([key(&g)]);
                app.entries = vec![g, unrelated];
                let expected_key = target.key.clone();
                app.open_cloud_remove(keys, None, Some(target), cx);
                let intent = app.cloud_library.removal.get().unwrap().id;
                app.open_cloud_keep_save_page(intent, cx);
                assert_eq!(app.preview.sheet, Some(PreviewSheet::Saves(expected_key)));
                assert!(app.removal_test_page().is_none());
                app.preview_back(cx);
                assert!(app.preview.sheet == Some(PreviewSheet::CloudRemove));
                assert_eq!(
                    app.cloud_library.removal.get().unwrap().stage,
                    RemovalStage::Choice
                );
                app.preview_dismiss(cx);
                assert_eq!(app.entries.len(), 2);
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn accepts_only_the_active_save_page_then_requires_a_separate_confirmation(
        cx: &mut TestAppContext,
    ) {
        let window = test_app_window(cx);
        window
            .update(cx, |app, _, cx| {
                let (g, target) = target();
                let identity = GameIdentity {
                    install_id: Uuid::new_v4().to_string(),
                    set_id: Uuid::new_v4().to_string(),
                    backend: "wine".into(),
                    ..Default::default()
                };
                let exact = target.key.clone();
                let keys = BTreeSet::from([key(&g)]);
                app.entries = vec![g];
                app.open_cloud_remove(keys.clone(), None, Some(target.clone()), cx);
                let first = app.cloud_library.removal.get().unwrap().id;
                assert!(app.cloud_library.removal.choose_uninstall(first));
                app.open_cloud_remove_backup(first, cx);
                assert!(matches!(app.preview.sheet, Some(PreviewSheet::Saves(_))));
                let page = app.removal_test_page().unwrap();
                let ticket = app
                    .permit_cloud_remove_backup(first, &exact, &page, &identity)
                    .unwrap();
                app.complete_cloud_remove_backup(ticket, &exact, &page, None, cx);
                assert!(matches!(app.preview.sheet, Some(PreviewSheet::Saves(_))));
                assert_eq!(
                    app.cloud_library.removal.get().unwrap().stage,
                    RemovalStage::BackingUp
                );
                let ticket = app
                    .permit_cloud_remove_backup(first, &exact, &page, &identity)
                    .unwrap();
                app.preview_dismiss(cx);
                app.open_cloud_remove(keys, None, Some(target), cx);
                let second = app.cloud_library.removal.get().unwrap().id;
                assert_ne!(first, second);
                assert!(app.cloud_library.removal.choose_uninstall(second));
                app.open_cloud_remove_backup(second, cx);
                app.complete_cloud_remove_backup(
                    ticket,
                    &exact,
                    &page,
                    Some(fixture_receipt(identity.clone())),
                    cx,
                );
                assert_eq!(
                    app.cloud_library.removal.get().unwrap().stage,
                    RemovalStage::BackingUp
                );
                let current = app.removal_test_page().unwrap();
                let valid = app
                    .permit_cloud_remove_backup(second, &exact, &current, &identity)
                    .unwrap();
                app.complete_cloud_remove_backup(
                    valid,
                    &exact,
                    &current,
                    Some(fixture_receipt(identity)),
                    cx,
                );
                assert!(app.preview.sheet == Some(PreviewSheet::CloudRemove));
                assert_eq!(
                    app.cloud_library.removal.get().unwrap().stage,
                    RemovalStage::Confirm
                );
                // The independent final confirmation is still needed.
                app.preview_dismiss(cx);
                assert!(app.cloud_library.removal.get().is_none());
                assert_eq!(app.entries.len(), 1);
            })
            .unwrap();
    }
}
