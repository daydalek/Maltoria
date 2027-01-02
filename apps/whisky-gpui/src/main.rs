//! Application entry, root view composition, and visual-test capture hook.
#![recursion_limit = "512"]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Presence, Spring, spring};
use gpui_kit::{prelude::*, *};

mod app_icon;
mod app_update;
mod archive_password_vault;
mod artwork;
mod bangumi_token;
mod bridge;
mod capture;
mod config;
mod desktop_open;
mod detail_palette;
mod guided_install;
mod host;
mod i18n;
mod controls;
mod create_bottle;
mod container_import;
mod cloud_archive;
mod cloud_preferences;
mod google_byoc;
mod immersive;
mod library_layout;
mod library_view;
#[cfg(target_os = "linux")]
mod linux_overlay;
#[cfg(target_os = "linux")]
mod linux_hud;
mod model;
mod metadata_editor;
mod platform;
#[cfg(feature = "visual-test")]
mod motion_capture;
mod preferences;
mod onboarding;
mod processes;
mod program_settings;
mod programs;
mod runtime;
mod saves;
mod scan;
mod state;
mod theme;
mod translation;
mod ui_state;
mod upscale;
mod views;
mod window_chrome;
mod windows;
mod winetricks;
#[cfg(all(test, feature = "visual-test", target_os = "linux"))]
mod cloud_capture_tests;
#[cfg(test)]
mod headless_state_machine_tests;
#[cfg(test)]
mod perf_harness;

use crate::controls::{col, icon, row, text_tip};
#[cfg(feature = "visual-test")]
use crate::model::demo_data;
use crate::state::{NoticeAction, NoticeTone, PreviewPage, WhiskyApp};
#[cfg(feature = "visual-test")]
use crate::state::PreviewSheet;
use crate::theme::{AppearanceMode, DETAIL_MS, NOTICE_MS, SIDEBAR_MS};
use crate::controls::TypeExt;

gpui_kit::actions!(
    whisky_preview,
    [
        DismissPreview,
        CloseWindow,
        NavigateBack,
        DetailPrevGame,
        DetailNextGame,
        QuitPreview,
        ToggleMotion,
        RefreshLibrary,
        FocusSearch,
        ShowAbout,
        ShowSettings,
        ToggleSidebar,
        AppearanceSystem,
        AppearanceLight,
        AppearanceDark,
        LanguageSystem,
        LanguageZhHans,
        LanguageJa,
        LanguageEn,
        LanguageKo,
        LanguageFr,
        LanguageEs,
        LanguageIt,
        LanguageDe,
        LanguageRu,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen
    ]
);

impl Render for WhiskyApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.preview.sheet == Some(crate::state::PreviewSheet::CloudArchive)
            || self.global_saves_open()
        {
            self.ensure_cloud_preferences(cx);
        }
        if self.preview.sheet == Some(crate::state::PreviewSheet::CloudArchive) {
            self.schedule_archive_retry(cx);
        }
        self.artwork_cache.update(cx, |cache, cx| cache.begin_frame(cx));
        crate::theme::sync_theme(self.appearance, Some(window), cx);
        self.sync_localized_inputs(window, cx);
        self.scroll_needs_measurement.set(false);
        let ww = f32::from(window.viewport_size().width);
        let wh = f32::from(window.viewport_size().height);
        let sw = spring(
            "sidebar-width",
            self.sidebar.width(),
            Spring::new(Duration::from_millis(SIDEBAR_MS))
                .with_epsilon(0.1)
                .with_travel(self.motion_enabled(cx)),
            window,
            cx,
        );
        let width = ww - sw;
        // Native fullscreen auto-hides the lights; simple (borderless)
        // fullscreen removes them entirely. Either way content hugs the edge.
        let fullscreen = window.is_fullscreen() || window.is_simple_fullscreen();
        let sidebar_chrome = self.sidebar_owns_chrome();
        self.apply_pending_tag_inputs(window, cx);
        let backdrop = self.backdrop(window, cx);
        let body = if self.inline_capture_active() {
            self.capture_panel(window, cx)
        } else if self.inline_settings_active() {
            if self.translation_page.active {
                self.translation_settings(window, cx)
            } else {
                self.application_settings(window, cx)
            }
        } else if self.preview.page == PreviewPage::Statistics {
            self.statistics_page(width, cx)
        } else if self.preview.page == PreviewPage::Launchers {
            self.launchers_page(cx)
        } else if self.preview.page == PreviewPage::Saves {
            div()
                .size_full()
                .min_h_0()
                .child(self.global_save_sheet(window, cx))
                .into_any_element()
        } else if self.preview.page != PreviewPage::Library {
            self.preview_page(window, cx)
        } else {
            self.library_page(width, window, cx)
        };
        let detail_timing = self.timing(DETAIL_MS, cx).easing(if self.detail_open {
            crate::theme::easing_emphasized_decelerate()
        } else {
            crate::theme::easing_emphasized_accelerate()
        });
        let presence = Presence::new("detail-presence", self.detail_open)
            .transition(detail_timing)
            .sample(window, cx);
        let notification = Presence::new("notice-presence", self.active_notice.is_some())
            .transition(self.timing(NOTICE_MS, cx))
            .sample(window, cx);
        let has_modal_overlay = self.preview.sheet.is_some()
            || self.launch_chooser.is_some()
            || self.clipboard_prompt.is_some()
            || self.legacy_fullscreen_prompt.is_some()
            || self.restore_failed()
            || self.native_d3dx9_prompt.is_some()
            || self.direct_draw_gdi_prompt.is_some()
            || self.bottle_dialog.is_some()
            || self.engine_dialog.is_some()
            || self.hitode_share_dialog.is_some()
            || self.import_bottles.is_some()
            || (self.setup_dialog && !self.settings_window.is_active())
            || self.about
            || (self.onboarding.is_some() && !self.settings_window.is_active())
            || (self.inline_settings_active()
                && self.translation_page.active
                && self.translation_page.wizard.is_some())
            || self.bridge_dialog
            || {
                #[cfg(target_os = "linux")]
                {
                    self.legacy_import_prompt
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            };
        let overlay_timing = self
            .timing(crate::theme::DURATION_SHORT_4, cx)
            .easing(if has_modal_overlay {
                crate::theme::easing_emphasized_decelerate()
            } else {
                crate::theme::easing_emphasized_accelerate()
            });
        let overlay_presence = Presence::new("modal-overlay-presence", has_modal_overlay)
            .transition(overlay_timing)
            .sample(window, cx);
        let mut root = col()
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(crate::theme::bg()))
            .font_family(platform::ui_font())
            .text_color(rgb(crate::theme::text()))
            .typ(theme::TypeRole::BodyLarge)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if this.onboarding.is_some() { return; }
                if let Some(path) = paths.0.first() {
                    this.open_external_file(path.clone(), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMotion, _, cx| {
                this.motion = !this.motion;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &AppearanceSystem, _, cx| {
                this.set_appearance(AppearanceMode::System, cx);
            }))
            .on_action(cx.listener(|this, _: &AppearanceLight, _, cx| {
                this.set_appearance(AppearanceMode::Light, cx);
            }))
            .on_action(cx.listener(|this, _: &AppearanceDark, _, cx| {
                this.set_appearance(AppearanceMode::Dark, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageSystem, _, cx| {
                this.set_language(crate::i18n::LanguageMode::System, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageZhHans, _, cx| {
                this.set_language(crate::i18n::LanguageMode::ZhHans, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageJa, _, cx| {
                this.set_language(crate::i18n::LanguageMode::Ja, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageEn, _, cx| {
                this.set_language(crate::i18n::LanguageMode::En, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageKo, _, cx| {
                this.set_language(crate::i18n::LanguageMode::Ko, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageFr, _, cx| {
                this.set_language(crate::i18n::LanguageMode::Fr, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageEs, _, cx| {
                this.set_language(crate::i18n::LanguageMode::Es, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageIt, _, cx| {
                this.set_language(crate::i18n::LanguageMode::It, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageDe, _, cx| {
                this.set_language(crate::i18n::LanguageMode::De, cx);
            }))
            .on_action(cx.listener(|this, _: &LanguageRu, _, cx| {
                this.set_language(crate::i18n::LanguageMode::Ru, cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshLibrary, _, cx| {
                if this.onboarding.is_some() { return; }
                if this.demo {
                    this.show_notice(crate::state::demo_notice(), cx);
                } else {
                    this.refresh_library(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if this.onboarding.is_some()
                    || this.bridge_dialog
                    || this.bottle_dialog.is_some()
                    || this.engine_dialog.is_some()
                    || this.hitode_share_dialog.is_some()
                    || this.launch_chooser.is_some()
                    || this.clipboard_prompt.is_some()
                    || this.legacy_import_prompt
                    || this.legacy_fullscreen_prompt.is_some()
                    || this.restore_failed()
                    || this.native_d3dx9_prompt.is_some()
                    || this.direct_draw_gdi_prompt.is_some()
                    || this.import_bottles.is_some()
                {
                    return;
                }
                if this.preview.sheet == Some(crate::state::PreviewSheet::Winetricks) {
                    if let Some(input) = this.preview.inputs.get("dependency-search") {
                        let handle = input.read(cx).focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                    return;
                }
                if let Some(crate::state::PreviewSheet::GameInfo(_)) = this.preview.sheet {
                    if let Some(input) = this.game_info.as_ref().and_then(|page| page.input.as_ref()) {
                        let handle = input.read(cx).focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                    return;
                }
                if this.preview.sheet.is_some() || this.detail_open {
                    return;
                }
                if this.settings || this.preview.page != PreviewPage::Library {
                    if this.settings {
                        this.close_settings(Some(window), cx);
                    }
                    this.preview.page = PreviewPage::Library;
                    this.selected_bottle = None;
                }
                let handle = this.search.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowAbout, _, cx| this.show_about(cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, _, cx| this.open_settings(cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                let next = this.sidebar.toggled(this.sidebar_collapsed_style);
                this.set_sidebar(next, cx);
            }))
            .on_action(cx.listener(|this, _: &QuitPreview, window, cx| {
                this.request_quit(window, cx);
            }))
            .on_action(cx.listener(|_, _: &MinimizeWindow, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_, _: &ZoomWindow, window, _| {
                window.zoom_window();
            }))
            .on_action(cx.listener(|_, _: &ToggleFullScreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| {
                window.remove_window();
            }))
            .on_action(cx.listener(|this, _: &NavigateBack, window, cx| {
                if this.preview.sheet.is_some() && !this.preview.sheet_history.is_empty() {
                    this.preview_back(cx);
                } else if this.preview.sheet.is_some() {
                    this.preview_dismiss(cx);
                } else if this.detail_open && this.detail_character.is_some() {
                    this.detail_character = None;
                    cx.notify();
                } else if this.detail_open && this.preview.sheet.is_none() {
                    this.close_detail(window, cx);
                } else if this.can_navigate_back() {
                    this.navigate_back(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DetailPrevGame, _, cx| {
                if this.detail_open && this.preview.sheet.is_none() && this.launch_chooser.is_none() {
                    this.step_detail_game(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DetailNextGame, _, cx| {
                if this.detail_open && this.preview.sheet.is_none() && this.launch_chooser.is_none() {
                    this.step_detail_game(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DismissPreview, window, cx| {
                if this.bridge_dialog {
                    this.bridge_dialog = false;
                } else if let Some(state) = &this.onboarding {
                    if !state.saving {
                        this.onboarding = None;
                    }
                } else if this.import_bottles.is_some() {
                    if !this.import_bottles.as_ref().is_some_and(|state| state.importing) {
                        this.import_bottles = None;
                    }
                } else if this.engine_dialog.is_some() {
                    this.dismiss_engine_dialog(cx);
                } else if this.hitode_share_dialog.is_some() {
                    this.dismiss_hitode_share_dialog(cx);
                } else if this.bottle_dialog.is_some() {
                    this.dismiss_bottle_dialog(cx);
                } else if this.legacy_import_prompt {
                    #[cfg(target_os = "linux")]
                    this.decline_legacy_import_prompt(cx);
                } else if this.restore_failed() {
                    this.finish_save_launch(false, cx);
                } else if this.legacy_fullscreen_prompt.is_some() {
                    this.dismiss_legacy_fullscreen(cx);
                } else if this.native_d3dx9_prompt.is_some() {
                    this.dismiss_native_d3dx9(cx);
                } else if this.direct_draw_gdi_prompt.is_some() {
                    this.dismiss_direct_draw_gdi(cx);
                } else if this.clipboard_prompt.is_some() {
                    this.dismiss_clipboard(cx);
                } else if this.launch_chooser.is_some() {
                    this.close_launch_chooser(window, cx);
                    return;
                } else if this.guided_install.as_ref().is_some_and(|s| s.is_modal_visible()) {
                    if !this.guided_install_job().is_some_and(crate::winetricks::InstallJob::running) {
                        this.dismiss_guided_install(true, cx);
                    }
                } else if this.setup_dialog && !this.setup_installing {
                    this.dismiss_setup(cx);
                } else if this.about {
                    this.dismiss_about();
                } else if this.inline_confirm_key.is_some() {
                    this.cancel_inline_confirm(cx);
                    return;
                } else if this.preview.sheet == Some(crate::state::PreviewSheet::Executable)
                    && this.executable_picker.is_some()
                {
                    this.cancel_executable_picker(cx);
                    if this.preview.sheet.is_none() {
                        this.restore_preview_sheet_focus(window, cx);
                    }
                    return;
                } else if this.preview.sheet.is_some() {
                    let generation = this.detail_open_generation;
                    this.preview_dismiss(cx);
                    this.restore_preview_sheet_focus(window, cx);
                    if this.preview.sheet.is_none()
                        && this.detail_open
                        && this.detail_open_generation == generation
                    {
                        this.refocus_detail_after_sheet(cx);
                    }
                    return;
                } else if this.dismiss_archive_download_details(window, cx)
                    || this.dismiss_save_backup_details(window, cx)
                {
                    return;
                } else if this.detail_open {
                    this.close_detail(window, cx);
                    return;
                } else if this.staggered_selection.is_some() {
                    this.staggered_selection = None;
                } else if this.inline_settings_active()
                    && this.translation_page.active
                    && this.translation_page.wizard.is_some()
                {
                    this.translation_page.close_wizard(Some(window), Some(cx));
                } else if this.settings {
                    this.close_settings(Some(window), cx);
                } else if this.clear_focused_library_search(window, cx) {
                    // The query is gone and the caret stays, so a second Escape
                    // takes the empty-field path and leaves the search.
                    cx.notify();
                    return;
                }
                this.focus_handle.focus(window, cx);
                cx.notify();
            }))
            // An expanded sidebar runs the full height and its header holds
            // the traffic lights; otherwise the toolbar spans the window's full
            // width so the sidebar's right border starts below it, never
            // slicing the traffic light cluster.
            .when(!sidebar_chrome, |root| {
                root.child(div().relative().child(self.toolbar(
                    platform::traffic_light_padding(0., 18., fullscreen),
                    window,
                    cx,
                )))
            })
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        div()
                            .w(px(sw))
                            .min_w(px(sw))
                            .h_full()
                            .overflow_hidden()
                            .flex_shrink_0()
                            .child(
                                col()
                                    .w(px(self.sidebar.layout_width()))
                                    .h_full()
                                    .when(sidebar_chrome, |column| {
                                        column.child(self.sidebar_header(fullscreen, window, cx))
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h_0()
                                            .tab_group()
                                            .tab_index(1)
                                            .child(self.sidebar(window, cx)),
                                    ),
                            ),
                    )
                    .child(
                        col()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(sidebar_chrome, |column| {
                                column.child(if self.page_uses_toolbar() {
                                    div()
                                        .relative()
                                        .child(self.toolbar(theme::SPACE_3XL, window, cx))
                                        .into_any_element()
                                } else {
                                    self.chrome_strip(window, cx)
                                })
                            })
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .child(backdrop)
                                    .child(div().relative().size_full().child(body)),
                            ),
                    ),
            );
        if presence.should_render() {
            if let Some(index) = self.detail {
                root = root.child(self.detail_panel(
                    index,
                    presence.progress,
                    ww,
                    wh,
                    fullscreen,
                    window,
                    cx,
                ));
            }
        }
        if self.preview.sheet.is_none() && self.launch_chooser.is_none() {
            if let Some(handle) = self.preview_sheet_return_focus.take() {
                handle.focus(window, cx);
            }
        }
        let mut modal_overlays: Vec<AnyElement> = Vec::new();
        if let Some(sheet) = self.preview.sheet.clone() {
            modal_overlays.push(self.preview_sheet(sheet, ww, wh, window, cx).into_any_element());
        }
        if self.launch_chooser.is_some() {
            modal_overlays.push(
                self.launch_chooser_dialog(ww, wh, window, cx)
                    .into_any_element(),
            );
        }
        if self.clipboard_prompt.is_some() {
            modal_overlays.push(self.clipboard_dialog(ww, wh, cx).into_any_element());
        }
        // Coalesce post-run compatibility prompts so at most one renders at a time.
        if self.legacy_fullscreen_prompt.is_some() {
            modal_overlays.push(
                self.legacy_fullscreen_dialog(ww, wh, cx)
                    .into_any_element(),
            );
        } else if self.native_d3dx9_prompt.is_some() {
            modal_overlays.push(self.native_d3dx9_dialog(ww, wh, cx).into_any_element());
        } else if self.direct_draw_gdi_prompt.is_some() {
            modal_overlays.push(
                self.direct_draw_gdi_dialog(ww, wh, cx)
                    .into_any_element(),
            );
        }
        if self.restore_failed() {
            modal_overlays.push(self.restore_failure_dialog(ww, wh, cx).into_any_element());
        }
        if self.bottle_dialog.is_some() {
            modal_overlays.push(
                self.bottle_dialog_view(ww, wh, window, cx)
                    .into_any_element(),
            );
        }
        if self.engine_dialog.is_some() {
            modal_overlays.push(
                self.engine_dialog_view(ww, wh, window, cx)
                    .into_any_element(),
            );
        }
        if self.hitode_share_dialog.is_some() {
            modal_overlays.push(
                self.hitode_share_dialog_view(ww, wh, window, cx)
                    .into_any_element(),
            );
        }
        if self.import_bottles.is_some() {
            modal_overlays.push(self.import_bottles_view(ww, wh, cx).into_any_element());
        }
        if self.setup_dialog && !self.settings_window.is_active() {
            modal_overlays.push(self.setup_dialog_view(ww, wh, cx).into_any_element());
        }
        if self.about {
            modal_overlays.push(self.about_dialog(ww, wh, cx).into_any_element());
        }
        if self.onboarding.is_some() && !self.settings_window.is_active() {
            modal_overlays.push(self.onboarding_view(ww, wh, cx).into_any_element());
        }
        if self.inline_settings_active()
            && self.translation_page.active
            && self.translation_page.wizard.is_some()
        {
            modal_overlays.push(
                self.translation_wizard_modal(ww, wh, window, cx)
                    .into_any_element(),
            );
        }
        // Recovery and quit errors must stay actionable even during setup saves.
        if self.bridge_dialog {
            modal_overlays.push(self.bridge_status_dialog(ww, wh, cx).into_any_element());
        }
        #[cfg(target_os = "linux")]
        if self.legacy_import_prompt {
            modal_overlays.push(
                self.legacy_import_prompt_dialog(ww, wh, cx)
                    .into_any_element(),
            );
        }
        if !modal_overlays.is_empty() {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(overlay_presence.progress)
                    .children(modal_overlays),
            );
        }
        #[cfg(target_os = "linux")]
        if let Some(bar) = self.legacy_import_status_bar(
            sw + 16.,
            if notification.should_render() { 78. } else { 16. },
        ) {
            root = root.child(bar);
        }
        if let Some(session) = self.guided_install.clone() {
            if session.is_modal_visible() {
                root = root.child(self.guided_install_modal(&session, ww, wh, cx));
            } else if session.is_card_visible() && !self.has_library_overlay_open() {
                let bottom_offset = if notification.should_render() { 84. } else { 20. };
                root = root.child(self.guided_install_card(&session, sw + 20., bottom_offset, cx));
            }
        }
        if notification.should_render()
            && let Some(notice) = self.active_notice.clone().or_else(|| self.last_notice.clone())
        {
            let (symbol, accent_rgb, border_rgba) = match notice.tone {
                NoticeTone::Info => (
                    "info",
                    crate::theme::accent_fg(),
                    crate::theme::toast_border(),
                ),
                NoticeTone::Success => (
                    "circle-check",
                    crate::theme::installed_fg(),
                    crate::theme::card_border(),
                ),
                NoticeTone::Warning => (
                    "triangle-alert",
                    crate::theme::warning_fg(),
                    crate::theme::warning_border(),
                ),
                NoticeTone::Danger => (
                    "circle-alert",
                    crate::theme::danger_fg(),
                    crate::theme::danger_border(),
                ),
            };
            let action_pill = notice.action.map(|action| {
                let strings = crate::i18n::s();
                let label = match action {
                    NoticeAction::OpenSaves => strings.save_remote.backup_open_saves,
                    NoticeAction::OpenCloudAccounts => strings.cloud_accounts.title,
                    NoticeAction::OpenSettings => strings.menus.settings,
                    NoticeAction::RetryLastSync => strings.common.retry,
                    NoticeAction::UndoLastRestore => strings.menus.undo,
                };
                row()
                    .id(("notice-action", notice.id))
                    .flex_shrink_0()
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_XS))
                    .rounded_full()
                    .bg(rgba(crate::theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(crate::theme::accent_subtle_border()))
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(crate::theme::accent_fg()))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(crate::theme::accent_subtle_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.trigger_notice_action(action, cx);
                    }))
                    .child(label)
            });
            let slide_y = (1. - notification.progress) * 8.;
            root = root.child(
                row()
                    .id(("notice-toast", notice.id))
                    .absolute()
                    .bottom(px(24. - slide_y))
                    .left(px(sw + 24.))
                    .max_w(px((ww - sw - 48.).clamp(280., 560.)))
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .pl(px(theme::SPACE_LG))
                    .pr(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_LG))
                    .rounded(px(crate::theme::RADIUS_MD))
                    .bg(rgb(crate::theme::toast_bg()))
                    .border_1()
                    .border_color(rgba(border_rgba))
                    .shadow_lg()
                    .opacity(notification.progress)
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(18.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(accent_rgb)),
                    )
                    .child(icon(symbol, theme::ICON_MD).text_color(rgb(accent_rgb)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typ(theme::TypeRole::BodyMedium)
                            .text_color(rgb(crate::theme::text()))
                            .child(notice.text),
                    )
                    .when_some(action_pill, |r, pill| r.child(pill))
                    .child(
                        div()
                            .id(("notice-dismiss", notice.id))
                            .size(px(22.))
                            .flex_shrink_0()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(crate::theme::hover())))
                            .tooltip(text_tip(crate::i18n::s().common.close))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_notice(cx);
                            }))
                            .child(
                                icon("x", theme::ICON_XS)
                                    .text_color(rgb(crate::theme::muted_color())),
                            ),
                    ),
            );
        }
        if let Some(widget) = self.archive_download_widget(sw + 12., ww - sw - 24., wh, cx) {
            root = root.child(widget);
        }
        if let Some(widget) = self.save_backup_widget(sw + 12., ww - sw - 24., wh, cx) {
            root = root.child(widget);
        }
        if self.scroll_needs_measurement.get() {
            window.request_animation_frame();
        }
        root
    }
}
#[cfg(feature = "visual-test")]
fn capture_preview(handle: AnyWindowHandle, view: Entity<WhiskyApp>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("screenshots");
        std::fs::create_dir_all(&out).unwrap();
        let names = [
            "library",
            "timeline",
            "details",
            "settings",
            "compact",
            "classic",
            "bottle",
            "configure-bottle",
            "programs",
            "run-settings",
            "scan-settings",
            "winetricks",
            "compact-bottle",
            "welcome",
            "source-preferences",
            "metadata-editor",
            "statistics",
            "statistics-compact",
            "immersive",
            "immersive-compact",
            "staggered",
            "staggered-compact",
            "timeline-hover",
            "timeline-detail",
            "sidebar-rail",
        ];
        for (stage, name) in names.into_iter().enumerate() {
            if std::env::var_os("WHISKY_STATISTICS_CAPTURE").is_some() && stage < 16 {
                continue;
            }
            // Captures must show settled geometry: springs frozen on their first
            // frame would leave every retargeted card mid-flight.
            let mut stage_mode = 0usize;
            handle
                .update(cx, |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.translation_page.dismiss();
                        this.settings = false;
                        this.detail_open = false;
                        this.preview.sheet = None;
                        this.onboarding = None;
                        this.preview.page = PreviewPage::Library;
                        this.mode = 0;
                        this.hovered = None;
                        this.timeline_selection = None;
                        this.selected_bottle = None;
                        this.motion = false;
                        match stage {
                            0 => window.resize(size(px(1280.), px(820.))),
                            1 => this.mode = 1,
                            2 => {
                                this.mode = 1;
                                this.open_detail(
                                    demo_data()
                                        .iter()
                                        .position(|g| g.title.starts_with("Saltlight"))
                                        .unwrap(),
                                    cx,
                                );
                            }
                            3 => this.settings = true,
                            4 => window.resize(size(px(900.), px(650.))),
                            5 => this.mode = 2,
                            6 => {
                                window.resize(size(px(1280.), px(820.)));
                                this.selected_bottle = Some(0);
                                this.preview.page = PreviewPage::Bottle;
                            }
                            7 => {
                                this.selected_bottle = Some(0);
                                this.preview.page = PreviewPage::ConfigureBottle;
                            }
                            8 => {
                                this.selected_bottle = Some(0);
                                this.preview.page = PreviewPage::Programs;
                            }
                            9 => this.open_preview_sheet(PreviewSheet::RunSettings(0), cx),
                            10 => this.open_preview_sheet(PreviewSheet::Scan, cx),
                            11 => this.open_preview_sheet(PreviewSheet::Winetricks, cx),
                            13 => {
                                window.resize(size(px(900.), px(650.)));
                                this.open_onboarding(true, cx);
                            }
                            14 => {
                                window.resize(size(px(920.), px(680.)));
                                this.open_onboarding(false, cx);
                                if let Some(state) = &mut this.onboarding {
                                    state.expanded = true;
                                }
                            }
                            15 => {
                                window.resize(size(px(1000.), px(780.)));
                                let mut editor = metadata_editor::MetadataEditor::default();
                                editor.accept_reply(&serde_json::json!({
                                    "record": {
                                        "version":1, "defaultSource":"bangumi",
                                        "categorySources":{"characters":"vndb"},
                                        "bindings":{"bangumi":"123","vndb":"v17"},
                                        "snapshots":{
                                            "bangumi":{"source":"bangumi","sourceID":"123","title":"作品的中文名称","summary":"来自所选平台的简介。"},
                                            "vndb":{"source":"vndb","sourceID":"v17","title":"Original title","characters":[{"id":"c1","name":"Character","originalName":"人物","role":"main"}]}
                                        }
                                    },
                                    "capabilities":{
                                        "bangumi":{"refresh":true,"characters":true},
                                        "vndb":{"refresh":true,"characters":true},
                                        "steam":{"refresh":true,"characters":false},
                                        "ymgal":{"refresh":true,"characters":false}
                                    }
                                })).unwrap();
                                this.game_info = Some(state::GameInfoPage {
                                    editor, active_tab: crate::metadata_editor::GameInfoTab::Details,
                                    container: "visual-fixture".into(), entry_id: "demo:0".into(),
                                    title: "作品的中文名称".into(), input: None, searching: false,
                                    search_submitted: None, sources_expanded: false,
                                    selected_character: None,
                                    applying: false, error: None, groups: Vec::new(), matches: None,
                                    config_message: None, config_error: None,
                                });
                                this.preview.sheet = Some(PreviewSheet::GameInfo(0));
                            }
                            16 | 17 => {
                                window.resize(if stage == 16 {
                                    size(px(1280.), px(900.))
                                } else {
                                    size(px(900.), px(700.))
                                });
                                this.preview.page = PreviewPage::Statistics;
                                this.preview.scroll_handles.borrow_mut().remove("statistics-scroll");
                            }
                            18 | 19 => {
                                window.resize(if stage == 18 {
                                    size(px(1280.), px(820.))
                                } else {
                                    size(px(900.), px(650.))
                                });
                                this.mode = 3;
                            }
                            20 | 21 => {
                                window.resize(if stage == 20 {
                                    size(px(1280.), px(820.))
                                } else {
                                    size(px(900.), px(650.))
                                });
                                this.mode = crate::preferences::STAGGERED_MODE;
                                // Focus one card per side so the rail shows
                                // the accent node, connector and dimmed
                                // siblings in both directions.
                                let ordered = this.ordered(cx);
                                if let Some(&index) = ordered.get(if stage == 20 { 0 } else { 1 }) {
                                    this.select_staggered(index, cx);
                                }
                            }
                            22 => {
                                window.resize(size(px(1280.), px(820.)));
                                this.mode = 1;
                                // Hover state lights the hovered row's
                                // node→card link and its play button.
                                let ordered = this.timeline_ordered(cx);
                                if let Some(&index) = ordered.get(1) {
                                    this.hovered = Some(index);
                                }
                            }
                            // A selected card hands the right of the window to
                            // its detail pane.
                            23 => {
                                window.resize(size(px(1280.), px(820.)));
                                this.mode = 1;
                                let ordered = this.timeline_ordered(cx);
                                if let Some(&index) = ordered.get(1) {
                                    this.select_timeline_game(index, cx);
                                }
                            }
                            // Last: the icon rail — the stage reset above does
                            // not restore the sidebar mode.
                            24 => {
                                window.resize(size(px(1280.), px(820.)));
                                this.set_sidebar(crate::state::SidebarMode::Icons, cx);
                            }
                            _ => {
                                window.resize(size(px(800.), px(580.)));
                                this.selected_bottle = Some(0);
                                this.preview.page = PreviewPage::ConfigureBottle;
                            }
                        }
                        stage_mode = this.mode;
                        cx.notify();
                    });
                })
                .unwrap();
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            handle
                .update(cx, |_, window, cx| {
                    // A startup task can still be applying the stored display
                    // mode, and the real cursor can rest anywhere over the
                    // window: pin both so the stage shows its own state only.
                    view.update(cx, |this, cx| {
                        this.mode = stage_mode;
                        if stage != 22 {
                            this.hovered = None;
                        }
                        cx.notify();
                    });
                    // `render_to_image` snapshots the last painted scene; an
                    // unchanged size (stage 23 resizes to the current extent)
                    // leaves the stage's update unpainted. Draw explicitly.
                    let _ = window.draw(cx);
                    window
                        .render_to_image()
                        .expect("GPU capture failed")
                        .save(out.join(format!("{name}.png")))
                        .unwrap();
                })
                .unwrap();
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(all(feature = "visual-test", target_os = "linux"))]
fn linux_x11_window_id(window: &Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let raw = HasWindowHandle::window_handle(window).ok()?.as_raw();
    match raw {
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        RawWindowHandle::Xlib(handle) => Some(handle.window as u32),
        _ => None,
    }
}

#[cfg(all(feature = "visual-test", target_os = "linux"))]
fn position_x11_window(window: &Window, w: f32, h: f32) {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _};
    let Some(win_id) = linux_x11_window_id(window) else {
        return;
    };
    let Ok((conn, _)) = x11rb::connect(None) else {
        return;
    };
    let aux = ConfigureWindowAux::new()
        .x(0)
        .y(0)
        .width(w.round().max(1.0) as u32)
        .height(h.round().max(1.0) as u32);
    let _ = conn.configure_window(win_id, &aux);
    let _ = conn.flush();
}

#[cfg(feature = "visual-test")]
fn save_window_capture(window: &mut Window, path: &std::path::Path) {
    #[cfg(not(target_os = "linux"))]
    {
        window
            .render_to_image()
            .expect("GPU detail capture failed")
            .save(path)
            .expect("save detail capture PNG");
    }
    #[cfg(target_os = "linux")]
    {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
        let win_id = linux_x11_window_id(window).expect("resolve X11 window id");
        let (conn, _) = x11rb::connect(None).expect("connect X11 for capture");
        let geom = conn
            .get_geometry(win_id)
            .expect("send get_geometry")
            .reply()
            .expect("read get_geometry reply");
        assert!(
            geom.width > 0 && geom.height > 0,
            "invalid X11 window geometry {}x{}",
            geom.width,
            geom.height
        );
        let _ = conn.flush();
        let img = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                win_id,
                0,
                0,
                geom.width,
                geom.height,
                u32::MAX,
            )
            .expect("send get_image")
            .reply()
            .expect("read X11 get_image reply");
        let w = u32::from(geom.width);
        let h = u32::from(geom.height);
        let expected = (w as usize) * (h as usize) * 4;
        assert!(
            img.data.len() >= expected,
            "X11 ZPixmap too short: {} < {}",
            img.data.len(),
            expected
        );
        let mut rgba = Vec::with_capacity(expected);
        for px in img.data[..expected].chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        image::RgbaImage::from_raw(w, h, rgba)
            .expect("construct RgbaImage from X11 pixels")
            .save(path)
            .expect("save detail capture PNG");
    }
}

#[cfg(feature = "visual-test")]
fn capture_detail(handle: AnyWindowHandle, view: Entity<WhiskyApp>, cx: &mut App) {
    let out = match std::env::var_os("WHISKY_DETAIL_CAPTURE") {
        Some(path) => std::path::PathBuf::from(path),
        None => return,
    };
    let fixture_path = match std::env::var_os("WHISKY_DETAIL_CAPTURE_FIXTURE") {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            eprintln!("WHISKY_DETAIL_CAPTURE_FIXTURE is required");
            return;
        }
    };
    let raw = std::fs::read_to_string(&fixture_path).expect("read detail capture fixture");
    let fixture: serde_json::Value =
        serde_json::from_str(&raw).expect("parse detail capture fixture JSON");
    std::fs::create_dir_all(&out).expect("create detail capture dir");

    cx.spawn(async move |cx| {
        let mut metrics = Vec::<serde_json::Value>::new();
        handle
            .update(cx, |_, _, cx| {
                view.update(cx, |this, cx| {
                    this.demo = false;
                    this.motion = false;
                    this.preview.sort = 1;
                    this.preview.page = PreviewPage::Library;
                    this.selected_bottle = None;
                    this.settings = false;
                    this.preview.sheet = None;
                    this.onboarding = None;
                    let bottles: Vec<crate::bridge::dto::Container> = fixture["bottles"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|b| crate::bridge::dto::Container {
                            path: b["path"].as_str().unwrap_or("/bottles/main").into(),
                            name: b["name"].as_str().unwrap_or("Main").into(),
                            available: true,
                        })
                        .collect();
                    let container_path = bottles
                        .first()
                        .map(|b| b.path.clone())
                        .unwrap_or_else(|| "/bottles/main".into());
                    this.apply_bridge_event(crate::bridge::BridgeEvent::Containers(bottles), cx);

                    let games = fixture["games"].as_array().cloned().unwrap_or_default();
                    let entries: Vec<crate::bridge::dto::EntryDto> = games
                        .iter()
                        .enumerate()
                        .map(|(idx, g)| {
                            let chars: Vec<serde_json::Value> = g["characters"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|c| {
                                    serde_json::json!({
                                        "id": c["id"].as_str().unwrap_or("c0"),
                                        "name": c["name"].as_str().unwrap_or(""),
                                        "originalName": c["original_name"].as_str(),
                                        "role": c["role"].as_str(),
                                        "voiceActor": c["voice_actor"].as_str(),
                                        "summary": c["summary"].as_str(),
                                    })
                                })
                                .collect();
                            let mut meta = serde_json::json!({
                                "title": g["title"].as_str(),
                                "originalTitle": g["original_title"].as_str(),
                                "developer": g["studio"].as_str(),
                                "releaseDate": g["release"].as_str(),
                                "summary": g["summary"].as_str(),
                                "notes": g["notes"].as_str(),
                                "characters": chars,
                            });
                            if let Some(s) = g["summary_source"].as_str() {
                                meta["provenance"] = serde_json::json!({ "summary": { "source": s } });
                            }
                            serde_json::from_value(serde_json::json!({
                                "id": g["id"].as_str().unwrap_or(&format!("entry:{idx}")),
                                "name": g["title"].as_str().unwrap_or(""),
                                "executable": g["executable"].as_str(),
                                "configured": true,
                                "tags": g["tags"].as_array().cloned().unwrap_or_default(),
                                "metadata": meta,
                            }))
                            .expect("build EntryDto fixture")
                        })
                        .collect();
                    this.apply_bridge_event(
                        crate::bridge::BridgeEvent::Entries {
                            container: container_path.clone(),
                            entries,
                        },
                        cx,
                    );
                    if let Some(bucket) = this.bottle_entries.get_mut(&container_path) {
                        for (game, g) in bucket.iter_mut().zip(games.iter()) {
                            game.art = g["art"].as_str().map(std::path::PathBuf::from);
                            game.landscape = g["landscape"].as_bool().unwrap_or(false);
                            game.rating = g["rating"].as_u64().map(|v| v as u8);
                            game.play_status = g["play_status"]
                                .as_str()
                                .and_then(crate::model::PlayStatus::from_wire);
                            game.play_time = g["play_time_secs"].as_u64();
                            game.last_played = g["last_played"].as_u64();
                            game.last_session_ended_at = g["last_played"].as_u64();
                            game.game_directory =
                                g["game_directory"].as_str().map(std::path::PathBuf::from);
                            if let Some(daily) = g["daily_play_time"].as_object() {
                                for (day, secs) in daily {
                                    if let Some(v) = secs.as_f64() {
                                        game.daily_play_time.insert(day.clone(), v);
                                    }
                                }
                            }
                            if let Some(chars) = g["characters"].as_array() {
                                for c in chars {
                                    if let (Some(cid), Some(img)) =
                                        (c["id"].as_str(), c["image"].as_str())
                                    {
                                        game.character_images.insert(cid.into(), img.into());
                                    }
                                }
                            }
                        }
                    }
                    this.rebuild_entries();
                    cx.notify();
                });
            })
            .unwrap();

        if let Some(shots) = fixture["shots"].as_array() {
            for shot in shots {
                let file = shot["file"].as_str().unwrap_or("detail.png");
                let game_index = shot["game_index"].as_u64().unwrap_or(0) as usize;
                let w = shot["width"].as_f64().unwrap_or(1440.0) as f32;
                let h = shot["height"].as_f64().unwrap_or(900.0) as f32;
                let tab = match shot["tab"].as_str().unwrap_or("overview") {
                    "characters" => crate::state::DetailTab::Characters,
                    "runtime" => crate::state::DetailTab::Runtime,
                    _ => crate::state::DetailTab::Overview,
                };
                let appearance = match shot["appearance"].as_str().unwrap_or("dark") {
                    "light" => crate::theme::AppearanceMode::Light,
                    _ => crate::theme::AppearanceMode::Dark,
                };
                let synopsis_expanded = shot["synopsis_expanded"].as_bool().unwrap_or(false);
                if let Some(lang) = shot["language"].as_str() {
                    let mode = match lang {
                        "zh-Hans" => crate::i18n::LanguageMode::ZhHans,
                        "ja" => crate::i18n::LanguageMode::Ja,
                        _ => crate::i18n::LanguageMode::En,
                    };
                    let _ = handle.update(cx, |_, _, cx| {
                        view.update(cx, |this, cx| this.set_language(mode, cx));
                    });
                }

                handle
                    .update(cx, |_, window, cx| {
                        window.resize(size(px(w), px(h)));
                        #[cfg(target_os = "linux")]
                        position_x11_window(window, w, h);
                        view.update(cx, |this, cx| {
                            this.set_appearance(appearance, cx);
                            this.motion = false;
                            this.open_detail(game_index, cx);
                            this.detail_tab = tab;
                            this.detail_synopsis_expanded = synopsis_expanded;
                            this.detail_scroll.set_offset(point(px(0.), px(0.)));
                            this.sync_detail_palette(game_index, false, cx);
                            cx.notify();
                        });
                        let _ = window.draw(cx);
                    })
                    .unwrap();

                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                handle
                    .update(cx, |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.detail_palette_from = this.detail_palette_to;
                            cx.notify();
                        });
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                handle
                    .update(cx, |_, window, cx| {
                        save_window_capture(window, &out.join(file));
                        let vp = window.viewport_size();
                        let (play_b, cover_b) = view.read_with(cx, |this, _| {
                            (this.detail_play_bounds.get(), this.detail_cover_bounds.get())
                        });
                        let rect = |b: Option<Bounds<Pixels>>| {
                            b.map(|r| {
                                serde_json::json!({
                                    "x": f32::from(r.origin.x),
                                    "y": f32::from(r.origin.y),
                                    "w": f32::from(r.size.width),
                                    "h": f32::from(r.size.height),
                                })
                            })
                        };
                        metrics.push(serde_json::json!({
                            "file": file,
                            "game_index": game_index,
                            "window_w": w,
                            "window_h": h,
                            "viewport_w": f32::from(vp.width),
                            "viewport_h": f32::from(vp.height),
                            "tab": shot["tab"].as_str().unwrap_or("overview"),
                            "appearance": shot["appearance"].as_str().unwrap_or("dark"),
                            "play_bounds": rect(play_b),
                            "cover_bounds": rect(cover_b),
                        }));
                    })
                    .unwrap();
            }
        }
        std::fs::write(
            out.join("metrics.json"),
            serde_json::to_string_pretty(&metrics).unwrap(),
        )
        .expect("write capture metrics.json");
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Value following `flag`, if the flag is present. `None` when absent, `Err`
/// when the flag has no value (so the caller can print usage).
fn cli_value<'a>(arguments: &'a [String], flag: &str) -> Result<Option<&'a str>, ()> {
    match arguments.iter().position(|argument| argument == flag) {
        Some(index) => match arguments.get(index + 1) {
            Some(value) if !value.starts_with("--") => Ok(Some(value.as_str())),
            _ => Err(()),
        },
        None => Ok(None),
    }
}

/// Native menu bar. GPUI does not add the standard macOS app menu, so About,
/// Settings and Quit are declared explicitly; text fields rely on the Editing
/// OS actions for their standard shortcuts.
pub(crate) fn install_menus(cx: &mut App) {
    let m = &crate::i18n::s().menus;
    let lang_mode = crate::i18n::language_mode();
    cx.set_menus(vec![
        Menu::new("Maltoria").items(vec![
            MenuItem::action(m.about, ShowAbout),
            MenuItem::separator(),
            MenuItem::action(m.settings, ShowSettings),
            MenuItem::separator(),
            MenuItem::action(m.quit, QuitPreview),
        ]),
        Menu::new(m.edit_menu).items(vec![
            MenuItem::os_action(m.undo, NoAction, OsAction::Undo),
            MenuItem::os_action(m.redo, NoAction, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(m.cut, NoAction, OsAction::Cut),
            MenuItem::os_action(m.copy, NoAction, OsAction::Copy),
            MenuItem::os_action(m.paste, NoAction, OsAction::Paste),
            MenuItem::os_action(m.select_all, NoAction, OsAction::SelectAll),
        ]),
        Menu::new(m.view_menu).items(vec![
            MenuItem::action(m.navigate_back, NavigateBack),
            MenuItem::separator(),
            MenuItem::action(m.focus_search, FocusSearch),
            MenuItem::action(m.refresh_library, RefreshLibrary),
            MenuItem::separator(),
            MenuItem::action(m.toggle_sidebar, ToggleSidebar),
            MenuItem::separator(),
            MenuItem::action(m.appearance_system, AppearanceSystem),
            MenuItem::action(m.appearance_light, AppearanceLight),
            MenuItem::action(m.appearance_dark, AppearanceDark),
            MenuItem::submenu(Menu::new(m.language_submenu).items(vec![
                MenuItem::action(m.language_system, LanguageSystem)
                    .checked(lang_mode == crate::i18n::LanguageMode::System),
                MenuItem::separator(),
                MenuItem::action("简体中文", LanguageZhHans)
                    .checked(lang_mode == crate::i18n::LanguageMode::ZhHans),
                MenuItem::action("日本語", LanguageJa)
                    .checked(lang_mode == crate::i18n::LanguageMode::Ja),
                MenuItem::action("English", LanguageEn)
                    .checked(lang_mode == crate::i18n::LanguageMode::En),
                MenuItem::action("한국어", LanguageKo)
                    .checked(lang_mode == crate::i18n::LanguageMode::Ko),
                MenuItem::action("Français", LanguageFr)
                    .checked(lang_mode == crate::i18n::LanguageMode::Fr),
                MenuItem::action("Español", LanguageEs)
                    .checked(lang_mode == crate::i18n::LanguageMode::Es),
                MenuItem::action("Italiano", LanguageIt)
                    .checked(lang_mode == crate::i18n::LanguageMode::It),
                MenuItem::action("Deutsch", LanguageDe)
                    .checked(lang_mode == crate::i18n::LanguageMode::De),
                MenuItem::action("Русский", LanguageRu)
                    .checked(lang_mode == crate::i18n::LanguageMode::Ru),
            ])),
            MenuItem::separator(),
            MenuItem::action(m.settings, ShowSettings),
        ]),
        Menu::new(m.window_menu).items(vec![
            MenuItem::action(m.close_window, CloseWindow),
            MenuItem::separator(),
            MenuItem::action(m.minimize, MinimizeWindow),
            MenuItem::action(m.zoom, ZoomWindow),
            MenuItem::separator(),
            MenuItem::action(m.fullscreen, ToggleFullScreen),
        ]),
    ]);
}

/// Window-level key bindings, shared by `main` and headless UI tests so the
/// simulated-keystroke tests drive the same binding table the app installs.
pub(crate) fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", DismissPreview, None),
        KeyBinding::new(platform::SHORTCUTS[0], QuitPreview, None),
        KeyBinding::new(platform::SHORTCUTS[1], RefreshLibrary, None),
        KeyBinding::new(platform::SHORTCUTS[2], ToggleMotion, None),
        KeyBinding::new(platform::SHORTCUTS[3], ShowSettings, None),
        KeyBinding::new(platform::SHORTCUTS[4], ToggleSidebar, None),
        KeyBinding::new(platform::SHORTCUTS[5], MinimizeWindow, None),
        KeyBinding::new(platform::SHORTCUTS[6], FocusSearch, None),
        KeyBinding::new(platform::SHORTCUTS[7], CloseWindow, None),
        KeyBinding::new(platform::SHORTCUTS[8], NavigateBack, None),
        KeyBinding::new(platform::DETAIL_PREV_SHORTCUT, DetailPrevGame, None),
        KeyBinding::new(platform::DETAIL_NEXT_SHORTCUT, DetailNextGame, None),
    ]);
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|argument| argument == "--save-identity") {
        let result = saves::store_root().and_then(|root| {
            maltoria_saves::identity::identity_command(&root, &arguments[1..])
        });
        match result {
            Ok(text) => { if !text.is_empty() { println!("{text}"); } }
            Err(error) => { eprintln!("{error}"); std::process::exit(1); }
        }
        return;
    }
    if arguments.iter().any(|argument| argument == "--print-bridge-status") {
        std::process::exit(bridge::print_status());
    }
    if arguments.iter().any(|argument| argument == "--print-runtime") {
        std::process::exit(bridge::print_runtime());
    }
    if arguments.iter().any(|argument| argument == "--print-config") {
        const USAGE: &str = "usage: whisky-gpui --print-config [--bottle <name-or-path>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::print_config(bottle));
    }
    if arguments.iter().any(|argument| argument == "--print-folders") {
        const USAGE: &str = "usage: whisky-gpui --print-folders [--bottle <name-or-path>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::print_folders(bottle));
    }
    if arguments.iter().any(|argument| argument == "--print-winetricks") {
        const USAGE: &str = "usage: whisky-gpui --print-winetricks [--bottle <name-or-path>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::print_winetricks(bottle));
    }
    if arguments.iter().any(|argument| argument == "--print-programs") {
        const USAGE: &str = "usage: whisky-gpui --print-programs [--bottle <name-or-path>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::print_programs(bottle));
    }
    if arguments.iter().any(|argument| argument == "--print-processes") {
        const USAGE: &str = "usage: whisky-gpui --print-processes [--bottle <name-or-path>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::print_processes(bottle));
    }
    if arguments.iter().any(|argument| argument == "--runtime-watch") {
        const USAGE: &str =
            "usage: whisky-gpui --runtime-watch [--seconds N] [--bottle <name-or-path>]";
        let seconds = match cli_value(&arguments, "--seconds") {
            Ok(Some(raw)) => match raw.parse::<u64>() {
                Ok(seconds) => seconds,
                Err(_) => {
                    eprintln!("{USAGE}");
                    std::process::exit(2);
                }
            },
            Ok(None) => 5,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(bottle) => bottle,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::watch_runtime(bottle, seconds));
    }
    if arguments.iter().any(|argument| argument == "--diagnose-launch") {
        const USAGE: &str =
            "usage: whisky-gpui --diagnose-launch --bottle <name-or-path> [--entry <substring>]";
        let bottle = match cli_value(&arguments, "--bottle") {
            Ok(Some(bottle)) => Some(bottle),
            Ok(None) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        let entry = match cli_value(&arguments, "--entry") {
            Ok(entry) => entry,
            Err(()) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        };
        std::process::exit(bridge::diagnose_launch(bottle, entry));
    }
    if arguments.iter().any(|argument| argument == "--print-library") {
        let all = arguments.iter().any(|argument| argument == "--all");
        let bottle = match arguments.iter().position(|argument| argument == "--bottle") {
            Some(index) => match arguments.get(index + 1) {
                Some(value) if !value.starts_with("--") => Some(value.as_str()),
                _ => {
                    eprintln!(
                        "usage: whisky-gpui --print-library [--bottle <name-or-path>] [--all]"
                    );
                    std::process::exit(2);
                }
            },
            None => None,
        };
        std::process::exit(bridge::print_library(bottle, all));
    }
    let startup_file = match desktop_open::parse(&arguments) {
        Ok(value) => value,
        Err(reason) => { eprintln!("{reason}"); std::process::exit(2); }
    };
    let pending_urls: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let url_dispatch: Rc<RefCell<Option<Box<dyn FnMut(Vec<PathBuf>)>>>> =
        Rc::new(RefCell::new(None));
    let application = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    {
        let pending_urls = pending_urls.clone();
        let url_dispatch = url_dispatch.clone();
        application.on_open_urls(move |urls| {
            let paths = urls
                .iter()
                .map(|raw| ui_state::path_from_open_url(raw))
                .collect::<Vec<_>>();
            if let Some(dispatch) = url_dispatch.borrow_mut().as_mut() {
                dispatch(paths);
            } else {
                // The launch URL can arrive before the window exists.
                pending_urls.borrow_mut().extend(paths);
            }
        });
    }
    google_byoc::init_grant_store();
    application.run(move |cx| {
            gpui_kit::init(cx);
            let language = ui_state::load_language();
            i18n::init(language);
            bind_shortcuts(cx);
            install_menus(cx);
            let appearance = ui_state::load_appearance();
            let (light_tone, dark_tone) = ui_state::load_base_tones();
            theme::set_base_tones(light_tone, dark_tone);
            cx.set_window_appearance(appearance.window_override());
            theme::sync_theme(appearance, None, cx);
            let _ = app_icon::init_on_startup();
            let bounds = ui_state::initial_window_bounds(cx);
            let (_handle, _view) = gpui_kit::open_window(
                WindowOptions {
                    #[cfg(target_os = "linux")]
                    app_id: Some("com.daydalek.Maltoria".into()),
                    #[cfg(target_os = "linux")]
                    window_decorations: Some(WindowDecorations::Client),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Maltoria".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(15.), px(21.))),
                    }),
                    window_bounds: Some(bounds),
                    window_min_size: Some(size(px(800.), px(580.))),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| WhiskyApp::new(window, cx)),
            )
            .expect("Failed to open GPUI preview");
            let main_id = _handle.window_id();
            let app_weak = _view.downgrade();
            cx.on_window_closed(move |cx, closed_id| {
                if closed_id == main_id || !cx.windows().iter().any(|handle| handle.window_id() == main_id) {
                    for handle in cx.windows() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    cx.quit();
                } else if let Some(app) = app_weak.upgrade() {
                    let _ = app.update(cx, |this, cx| {
                        this.handle_secondary_window_closed(closed_id, cx);
                    });
                }
            })
            .detach();
            #[cfg(target_os = "linux")]
            {
                linux_overlay::start(&_view, cx);
                linux_hud::start(&_view, cx);
            }
            if let Some(file) = startup_file.clone() {
                let _ = _view.update(cx, |this, cx| this.receive_external_file(file, cx));
            }
            let async_cx = cx.to_async();
            let url_view = _view.clone();
            for path in std::mem::take(&mut *pending_urls.borrow_mut()) {
                let _ = url_view.update(cx, |this, cx| this.open_external_file(path, cx));
            }
            *url_dispatch.borrow_mut() = Some(Box::new(move |paths| {
                let cx = async_cx.clone();
                let view = url_view.clone();
                cx.update(|cx| {
                    let _ = view.update(cx, |this, cx| {
                        for path in paths {
                            this.open_external_file(path, cx);
                        }
                    });
                });
            }));
            cx.activate(true);
            #[cfg(feature = "visual-test")]
            if std::env::var_os("WHISKY_MOTION_CAPTURE").is_some() {
                motion_capture::run(_handle, _view.clone(), cx);
            }
            #[cfg(feature = "visual-test")]
            if std::env::var_os("WHISKY_DEMO_CAPTURE").is_some() {
                capture_preview(_handle, _view.clone(), cx);
            }
            #[cfg(feature = "visual-test")]
            if std::env::var_os("WHISKY_DETAIL_CAPTURE").is_some() {
                capture_detail(_handle, _view, cx);
            }
        });
}
