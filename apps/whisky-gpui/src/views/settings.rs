//! Application settings surface.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::{prelude::*, *};

use crate::controls::{
    brand_mark, col, energy_banner, energy_gradient_fill, energy_ribbon, icon, muted, pill_badge,
    row,
};
use crate::translation::credential_storage_label;
use crate::preferences;
use crate::state::{SettingsSection, WhiskyApp};
use crate::theme::*;
use crate::theme;
use crate::controls::TypeExt;

const BLUR_SLIDER_WIDTH: f32 = 132.;
const BLUR_SLIDER_THUMB: f32 = 12.;

/// The blur level under the pointer, snapped to the decode variants the
/// artwork cache can produce.
fn blur_level_at(x: f32, bounds: [f32; 2]) -> f64 {
    let max = f32::from(crate::artwork::BLUR_LEVELS - 1);
    if bounds[1] <= 0. {
        return 0.;
    }
    f64::from(((x - bounds[0]) / bounds[1] * max).round().clamp(0., max))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn cover_upscale_label() -> &'static str {
    crate::i18n::s().settings.cover_upscale
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn cover_engine_label() -> &'static str {
    crate::i18n::s().settings.cover_engine
}

#[cfg(target_os = "macos")]
fn cover_engines() -> [(&'static str, &'static str); 2] {
    let s = &crate::i18n::s().settings;
    [
        (s.cover_engine_realcugan_mac, "realcugan"),
        (s.cover_engine_anime4k_mac, "anime4k"),
    ]
}
#[cfg(target_os = "linux")]
fn cover_engines() -> [(&'static str, &'static str); 2] {
    let s = &crate::i18n::s().settings;
    [
        (s.cover_engine_realcugan_gpu_linux, "realcugan"),
        (s.cover_engine_realcugan_cpu_linux, "realcugan-cpu"),
    ]
}

#[cfg(not(target_os = "linux"))]
fn terminals() -> [(&'static str, &'static str); 3] {
    [
        ("Terminal", preferences::TERMINAL_VALUES[0]),
        ("iTerm2", preferences::TERMINAL_VALUES[1]),
        ("Warp", preferences::TERMINAL_VALUES[2]),
    ]
}

#[cfg(target_os = "linux")]
fn terminals() -> [(&'static str, &'static str); 5] {
    let s = &crate::i18n::s().settings;
    [
        (s.terminal_auto, preferences::TERMINAL_VALUES[0]),
        (s.terminal_system, preferences::TERMINAL_VALUES[1]),
        ("GNOME Terminal", preferences::TERMINAL_VALUES[2]),
        ("XTerm", preferences::TERMINAL_VALUES[3]),
        ("Foot", preferences::TERMINAL_VALUES[4]),
    ]
}

impl WhiskyApp {
    /// One-click derivation for the whole library, with live progress; the same
    /// button cancels a pass that is already running.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn cover_batch_row(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let running = self.cover_batch;
        let (action, detail) = match running {
            Some(batch) => (
                crate::i18n::s().settings.cover_batch_cancel(batch.done, batch.total),
                s.cover_batch_running_desc.to_owned(),
            ),
            None => (
                s.cover_batch_all.to_owned(),
                s.cover_batch_idle_desc.to_owned(),
            ),
        };
        let disabled = running.is_none()
            && (self.cover_upscale == crate::upscale::Factor::Off || !crate::upscale::ready());
        col()
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_LG))
            .when(running.is_some(), |d| d.child(energy_banner(detail.clone())))
            .child(
                row()
                    .gap(px(theme::SPACE_2XL))
                    .items_start()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .child(icon("sparkles", theme::ICON_MD).text_color(rgb(energy_violet())))
                                    .child(s.cover_batch_title),
                            )
                            .when(running.is_none(), |c| {
                                c.child(muted(detail).line_height(relative(1.4)))
                            }),
                    )
                    .child(
                        Button::new("cover-batch")
                            .icon(icon("sparkles", theme::ICON_SM))
                            .label(action)
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, _, cx| this.start_cover_batch(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Stepped backdrop blur. Each notch is a cached decode variant, so a
    /// drag only swaps which prepared image the backdrop draws — it never
    /// queues work mid-level. Disabled while the fill toggle is off.
    fn backdrop_blur_row(&self, cx: &Context<Self>) -> AnyElement {
        let enabled = self.flag("backdrop-fill");
        let max = crate::artwork::BLUR_LEVELS - 1;
        let level = self.backdrop_blur.min(max);
        let fraction = f32::from(level) / f32::from(max);
        let thumb = fraction * BLUR_SLIDER_WIDTH - BLUR_SLIDER_THUMB / 2.;
        let ticks: Vec<AnyElement> = (1..max)
            .map(|index| {
                let offset = BLUR_SLIDER_WIDTH * f32::from(index) / f32::from(max);
                div()
                    .absolute()
                    .left(px(offset - 1.))
                    .top(px(BLUR_SLIDER_THUMB / 2. + 0.5 + 1.))
                    .size(px(3.))
                    .rounded_full()
                    .bg(rgba(round_btn_border()))
                    .into_any_element()
            })
            .collect();
        // Hit testing needs the track's window position; prepaint is the only
        // place GPUI hands it out.
        let bounds = std::rc::Rc::new(std::cell::Cell::new([0f32; 2]));
        let measured = bounds.clone();
        let down = bounds.clone();
        let moved = bounds.clone();
        let mut track = div()
            .id("backdrop-blur-track")
            .relative()
            .w(px(BLUR_SLIDER_WIDTH))
            .h(px(BLUR_SLIDER_THUMB + 6.))
            .opacity(if enabled { 1. } else { 0.4 })
            .child(
                canvas(
                    move |bounds, _, _| {
                        measured.set([
                            f32::from(bounds.origin.x),
                            f32::from(bounds.size.width),
                        ]);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(BLUR_SLIDER_THUMB / 2. + 0.5))
                    .h(px(5.))
                    .w_full()
                    .rounded_full()
                    .bg(rgba(slider_track_bg())),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(BLUR_SLIDER_THUMB / 2. + 0.5))
                    .h(px(5.))
                    .w(px(BLUR_SLIDER_WIDTH * fraction))
                    .rounded_full()
                    .overflow_hidden()
                    .child(energy_gradient_fill(
                        90.,
                        &energy_malt_gradient(),
                    ))
            )
            .children(ticks)
            .child(
                div()
                    .absolute()
                    .left(px(thumb.clamp(0., BLUR_SLIDER_WIDTH - BLUR_SLIDER_THUMB)))
                    .top(px(3.))
                    .size(px(BLUR_SLIDER_THUMB))
                    .rounded_full()
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgba(slider_thumb_border()))
                    .shadow_xs(),
            );
        if enabled {
            track = track
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if event.click_count >= 2 {
                            this.reset_backdrop_blur(cx);
                            return;
                        }
                        this.set_backdrop_blur(
                            blur_level_at(f32::from(event.position.x), down.get()),
                            cx,
                        );
                    }),
                )
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    if !event.dragging() {
                        return;
                    }
                    this.set_backdrop_blur(
                        blur_level_at(f32::from(event.position.x), moved.get()),
                        cx,
                    );
                }));
        }
        let s = &crate::i18n::s().settings;
        let blur_names = crate::preferences::backdrop_blur_names();
        row()
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_2XL))
            .items_center()
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(s.backdrop_blur)
                    .child(
                        muted(s.backdrop_blur_desc)
                            .line_height(relative(1.4)),
                    ),
            )
            .child(track)
            .child(
                muted(blur_names[usize::from(level)])
                    .w(px(30.))
                    .typ(theme::TypeRole::LabelLarge),
            )
            .into_any_element()
    }

    #[cfg(target_os = "linux")]
    fn cover_upscale_status(&self) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let text = if crate::upscale::ready() {
            s.cover_upscale_linux_ready
        } else {
            s.cover_upscale_linux_missing
        };
        row()
            .py(px(theme::SPACE_LG))
            .child(muted(text).line_height(relative(1.4)))
            .into_any_element()
    }

    fn terminal_preferences(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let term_list = terminals();
        #[cfg(not(target_os = "linux"))]
        {
            return self.choice_pairs("terminal", s.preferred_terminal, &term_list, cx);
        }
        #[cfg(target_os = "linux")]
        {
            let selected = self
                .preview
                .choices
                .get("terminal")
                .map(|value| value.as_ref())
                .unwrap_or("auto");
            let label = term_list
                .iter()
                .find(|(_, id)| *id == selected)
                .map(|(label, _)| *label)
                .unwrap_or(s.terminal_configured);
            let choices = term_list
                .iter()
                .copied()
                .filter(|(_, id)| {
                    *id == "auto"
                        || self.host_terminals.as_ref().is_some_and(|status| {
                            status.available.iter().any(|term| term.id == *id)
                        })
                })
                .collect::<Vec<_>>();
            let status = if !self.service_available("system.terminals") {
                s.terminal_service_unavailable.to_owned()
            } else {
                self.host_terminal_error
                    .clone()
                    .unwrap_or_else(|| match &self.host_terminals {
                        Some(status) if status.available.is_empty() => {
                            s.terminal_none_available.to_owned()
                        }
                        Some(status)
                            if selected != "auto"
                                && !status.available.iter().any(|term| term.id == selected) =>
                        {
                            s.terminal_preferred_unavailable.to_owned()
                        }
                        Some(status) if !status.display_available => {
                            s.terminal_need_display.to_owned()
                        }
                        Some(status) => status
                            .available
                            .iter()
                            .map(|term| format!("{} · {}", term.name, term.path))
                            .collect::<Vec<_>>()
                            .join("；"),
                        None => s.terminal_discovering.to_owned(),
                    })
            };
            let view = cx.entity().downgrade();
            let enabled = self
                .host_terminals
                .as_ref()
                .is_some_and(|status| !status.available.is_empty())
                && self.service_available("system.terminals")
                && self.service_available("preferences.set");
            crate::controls::col()
                .gap(px(theme::SPACE_SM))
                .child(
                    row()
                        .py(px(theme::SPACE_LG))
                        .gap(px(theme::SPACE_2XL))
                        .child(div().flex_1().child(s.preferred_terminal))
                        .child(
                            Button::new("linux-terminal")
                                .label(format!("{label}  ⌄"))
                                .disabled(!enabled)
                                .dropdown_menu(move |mut menu, _, _| {
                                    for &(label, id) in &choices {
                                        let view = view.clone();
                                        menu = menu.item(PopupMenuItem::new(label).on_click(
                                            move |_, _, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.command(
                                                        super::Command::Choose("terminal", id),
                                                        cx,
                                                    )
                                                });
                                            },
                                        ));
                                    }
                                    menu
                                }),
                        )
                        .child(
                            Button::new("refresh-terminals")
                                .label(s.terminal_redetect)
                                .disabled(!self.service_available("system.terminals"))
                                .on_click(
                                    cx.listener(|this, _, _, _| this.bridge.load_terminals()),
                                ),
                        ),
                )
                .child(muted(status).typ(theme::TypeRole::LabelLarge))
                .into_any_element()
        }
    }

    #[cfg(target_os = "linux")]
    fn desktop_preferences(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let installed = self
            .desktop_status
            .as_ref()
            .is_some_and(|status| status.installed);
        let message = if !self.service_available("system.desktop.status") {
            s.desktop_service_unavailable.into()
        } else {
            self.desktop_error
                .clone()
                .or_else(|| {
                    self.desktop_status
                        .as_ref()
                        .map(|status| status.path.clone())
                })
                .unwrap_or_else(|| s.desktop_reading.into())
        };
        crate::controls::col()
            .gap(px(theme::SPACE_SM))
            .child(
                row()
                    .py(px(theme::SPACE_LG))
                    .gap(px(theme::SPACE_2XL))
                    .child(div().flex_1().child(s.desktop_entry_title))
                    .child(
                        Button::new("install-desktop")
                            .label(if self.desktop_installing {
                                s.desktop_adding
                            } else if self
                                .desktop_status
                                .as_ref()
                                .is_some_and(|status| status.needs_update)
                            {
                                s.desktop_update
                            } else if installed {
                                s.desktop_added
                            } else {
                                s.desktop_add
                            })
                            .disabled(
                                self.desktop_installing
                                    || !self.service_available("system.desktop.install"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.desktop_installing = true;
                                this.desktop_error = None;
                                this.bridge.desktop_integration(true);
                                cx.notify();
                            })),
                    ),
            )
            .child(muted(message).typ(theme::TypeRole::LabelLarge))
            .into_any_element()
    }

    pub(crate) fn application_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let metadata = self.metadata_section(window, cx);
        let network = self.network_section(cx);
        let native_engines = self.native_engines_section(window, cx);
        self.form(
            "app-settings-scroll",
            vec![
                self.general_section(cx),
                self.library_prefs_section(cx),
                self.translation_entry_section(cx),
                metadata,
                self.default_backend_section(cx),
                self.runtime_section(cx),
                #[cfg(target_os = "macos")]
                self.hitode_section(cx),
                #[cfg(target_os = "linux")]
                self.hitode_local_section(cx),
                network,
                #[cfg(not(target_os = "linux"))]
                self.gptk_section(cx),
                self.engines_section(cx),
                native_engines,
            ], cx,
        )
    }

    pub(crate) fn settings_section_page(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sections = match section {
            SettingsSection::General => vec![self.general_section(cx), self.app_icon_section(cx)],
            SettingsSection::Library => vec![self.library_prefs_section(cx)],
            SettingsSection::Translation => vec![self.translation_entry_section(cx)],
            SettingsSection::Metadata => vec![self.metadata_section(window, cx)],
            SettingsSection::Runtime => vec![
                self.default_backend_section(cx),
                self.runtime_section(cx),
                #[cfg(target_os = "macos")]
                self.hitode_section(cx),
                #[cfg(target_os = "linux")]
                self.hitode_local_section(cx),
                #[cfg(not(target_os = "linux"))]
                self.gptk_section(cx),
                self.engines_section(cx),
                self.native_engines_section(window, cx),
            ],
            SettingsSection::Network => vec![self.network_section(cx)],
        };
        self.form(section.scroll_id(), sections, cx)
    }

    fn general_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let bottle_location = self
            .default_bottle_location
            .clone()
            .unwrap_or_else(|| s.reading_bottle_location.into());
        let terminal = self.terminal_preferences(cx);
        #[cfg(target_os = "linux")]
        let terminal = crate::controls::col()
            .gap(px(theme::SPACE_MD))
            .child(terminal)
            .child(self.desktop_preferences(cx))
            .into_any_element();
        self.section(
            "general",
            s.general_title,
            vec![
                self.toggle(
                    "kill",
                    s.kill_on_terminate_title,
                    if self.toggle_available("kill") {
                        s.kill_on_terminate_desc
                    } else {
                        s.kill_on_terminate_unavailable
                    },
                    cx,
                ),
                // "Show Whisky in Menu Bar" is deliberately absent: the
                // GPUI toolkit has no menu-bar/status-item API, so
                // the toggle would write a shared default nothing
                // reads here. It stays in the schema for SwiftUI.
                #[cfg(not(target_os = "linux"))]
                self.choice_pairs(
                    "appearance",
                    s.appearance_label,
                    &crate::theme::appearance_options(),
                    cx,
                ),
                self.choice_pairs(
                    "base-tone-light",
                    s.base_tone_light_label,
                    &crate::theme::BaseTone::options(false),
                    cx,
                ),
                self.choice_pairs(
                    "base-tone-dark",
                    s.base_tone_dark_label,
                    &crate::theme::BaseTone::options(true),
                    cx,
                ),
                self.choice_pairs(
                    "language",
                    s.language_label,
                    &crate::i18n::LanguageMode::options(),
                    cx,
                ),
                terminal,
                row()
                    .py(px(theme::SPACE_LG))
                    .gap(px(theme::SPACE_2XL))
                    .child(div().flex_1().min_w_0().child(s.default_bottle_location))
                    .child(
                        muted(bottle_location)
                            .max_w(relative(0.5))
                            .truncate(),
                    )
                    .child(
                        Button::new("choose-bottle-location")
                            .label(s.change_ellipsis)
                            .disabled(
                                !self.service_available("system.chooseFolder")
                                    || !self.service_available("preferences.set"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_bottle_location(cx);
                            })),
                    )
                    .into_any_element(),
                #[cfg(target_os = "linux")]
                self.legacy_data_import_row(cx),
            ],
            cx,
        )
    }

    #[cfg(target_os = "linux")]
    fn legacy_data_import_row(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let message = self.legacy_import_status_text().unwrap_or_else(|| {
            self.legacy_import_message
                .clone()
                .unwrap_or_else(|| s.import_original_desc.into())
        });
        crate::controls::col()
            .gap(px(theme::SPACE_SM))
            .child(
                row()
                    .py(px(theme::SPACE_LG))
                    .gap(px(theme::SPACE_2XL))
                    .child(div().flex_1().min_w_0().child(s.import_original_title))
                    .child(
                        Button::new("import-original-data")
                            .label(if self.legacy_importing {
                                s.import_original_busy
                            } else {
                                s.import_original_action
                            })
                            .disabled(
                                self.legacy_importing
                                    || !self.service_available("system.importLegacyData"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.import_legacy_data(cx);
                            })),
                    ),
            )
            .child(muted(message).typ(theme::TypeRole::LabelLarge))
            .into_any_element()
    }

    fn app_icon_section(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let active_preset = self.app_icon.choice.active_preset();
        let custom_path = self.app_icon.choice.custom_path();
        let is_default = self.app_icon.choice.is_default();

        let header = row()
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_XL))
            .items_center()
            .child(brand_mark(52.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(s.app_icon_desc)
                    .child(
                        muted(s.app_icon_formats_hint)
                            .typ(theme::TypeRole::LabelLarge)
                            .line_height(relative(1.4)),
                    ),
            )
            .child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .child(
                        Button::new("choose-app-icon")
                            .icon(icon("image", theme::ICON_SM))
                            .label(s.app_icon_choose_custom)
                            .disabled(!self.service_available("system.choosePath"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_custom_app_icon(cx);
                            })),
                    )
                    .child(
                        Button::new("reset-app-icon")
                            .ghost()
                            .label(s.app_icon_reset)
                            .disabled(is_default)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_app_icon(cx);
                            })),
                    ),
            )
            .into_any_element();

        let mut tiles: Vec<AnyElement> = crate::app_icon::PresetIcon::ALL
            .into_iter()
            .map(|preset| {
                let selected = active_preset == Some(preset);
                let preview = crate::app_icon::preset_preview(preset);
                let tile_id = SharedString::from(format!("app-icon-preset-{}", preset.id()));
                let mut tile = col()
                    .id(tile_id)
                    .w(px(76.))
                    .py(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_XS))
                    .gap(px(theme::SPACE_XS))
                    .items_center()
                    .rounded(px(theme::RADIUS_MD))
                    .border_1()
                    .border_color(if selected {
                        rgb(ACCENT).into()
                    } else {
                        rgba(card_border())
                    })
                    .bg(if selected {
                        rgba(accent_subtle_bg())
                    } else {
                        rgba(0x0000_0000)
                    })
                    .cursor_pointer()
                    .hover(|style| {
                        style.bg(if selected {
                            rgba(accent_subtle_hover())
                        } else {
                            rgba(hover())
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_preset_app_icon(preset, cx);
                    }));

                let mut icon_box = div()
                    .size(px(44.))
                    .rounded(px(11.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if selected {
                        rgb(ACCENT).into()
                    } else {
                        rgba(card_border())
                    });
                if let Some(image) = preview {
                    icon_box = icon_box.child(img(image).size_full().object_fit(ObjectFit::Cover));
                } else {
                    icon_box = icon_box.bg(rgb(ACCENT));
                }

                tile = tile.child(icon_box).child(
                    div()
                        .typ(theme::TypeRole::LabelSmall)
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(rgb(if selected { text() } else { subtext() }))
                        .truncate()
                        .child(preset.label()),
                );
                tile.into_any_element()
            })
            .collect();

        if let Some(path) = custom_path {
            let preview = crate::app_icon::custom_preview(path);
            let mut icon_box = div()
                .size(px(44.))
                .rounded(px(11.))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(ACCENT));
            if let Some(image) = preview {
                icon_box = icon_box.child(img(image).size_full().object_fit(ObjectFit::Cover));
            } else {
                icon_box = icon_box.bg(rgb(ACCENT));
            }
            tiles.push(
                col()
                    .id("app-icon-custom-active")
                    .w(px(76.))
                    .py(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_XS))
                    .gap(px(theme::SPACE_XS))
                    .items_center()
                    .rounded(px(theme::RADIUS_MD))
                    .border_1()
                    .border_color(rgb(ACCENT))
                    .bg(rgba(accent_subtle_bg()))
                    .child(icon_box)
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelSmall)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(text()))
                            .truncate()
                            .child(s.app_icon_custom_label),
                    )
                    .into_any_element(),
            );
        }

        let picker_row = row()
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_SM))
            .flex_wrap()
            .children(tiles)
            .into_any_element();

        let mut rows = vec![
            header,
            picker_row,
            row()
                .gap(px(theme::SPACE_3XL))
                .py(px(theme::SPACE_LG))
                .items_start()
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(theme::SPACE_XS))
                        .child(s.app_icon_auto_appearance_title)
                        .child(muted(s.app_icon_auto_appearance_desc).line_height(relative(1.4))),
                )
                .child(
                    Switch::new("auto-appearance-icon")
                        .accessibility_label(s.app_icon_auto_appearance_title)
                        .checked(self.app_icon.auto_appearance_icon)
                        .on_change(cx.listener(|this, _, _, cx| {
                            this.toggle_auto_appearance_icon(cx);
                        })),
                )
                .into_any_element(),
        ];

        #[cfg(target_os = "macos")]
        {
            let desc = if crate::app_icon::running_in_app_bundle() {
                s.app_icon_persist_bundle_desc
            } else {
                s.app_icon_persist_bundle_dev_hint
            };
            rows.push(
                row()
                    .gap(px(theme::SPACE_3XL))
                    .py(px(theme::SPACE_LG))
                    .items_start()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(s.app_icon_persist_bundle_title)
                            .child(muted(desc).line_height(relative(1.4))),
                    )
                    .child(
                        Switch::new("persist-bundle-icon")
                            .accessibility_label(s.app_icon_persist_bundle_title)
                            .checked(self.app_icon.persist_bundle_icon)
                            .on_change(cx.listener(|this, _, _, cx| {
                                this.toggle_persist_bundle_icon(cx);
                            })),
                    )
                    .into_any_element(),
            );
        }

        if let Some(error) = self.app_icon_error.as_ref() {
            rows.push(
                div()
                    .py(px(theme::SPACE_SM))
                    .typ(theme::TypeRole::LabelLarge)
                    .text_color(rgb(DANGER))
                    .child(error.clone())
                    .into_any_element(),
            );
        }

        self.section("app-icon", s.app_icon_title, rows, cx)
    }

    fn library_prefs_section(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        let mut rows = vec![
            self.library_mode_cards(cx),
            self.toggle(
                "refresh",
                s.refresh_after_exit,
                if self.toggle_available("refresh") {
                    ""
                } else {
                    s.refresh_after_exit_unavailable
                },
                cx,
            ),
            self.toggle(
                "group-by-studio",
                s.group_by_studio,
                s.group_by_studio_desc,
                cx,
            ),
            self.choice_pairs(
                "tag-bar-mode",
                s.tag_bar_mode,
                &[
                    (s.tag_bar_pull_down, "pull-down"),
                    (s.tag_bar_always, "always"),
                ],
                cx,
            ),
        ];
        if self.tag_bar_mode == crate::ui_state::TagBarMode::PullDown {
            rows.push(
                row()
                    .py(px(theme::SPACE_LG))
                    .gap(px(theme::SPACE_2XL))
                    .items_center()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(s.tag_bar_hint_title)
                            .child(
                                muted(s.tag_bar_hint_desc)
                                    .line_height(relative(1.4)),
                            ),
                    )
                    .child(
                        Button::new("replay-tag-bar-hint")
                            .label(s.tag_bar_hint_replay)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.command(super::Command::ReplayTagBarHint, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        rows.extend([
            self.toggle(
                "mixed",
                s.mixed_cover,
                s.mixed_cover_desc,
                cx,
            ),
            self.toggle("single-title", s.single_line_titles, "", cx),
            self.toggle(
                "backdrop-fill",
                s.backdrop_fill,
                s.backdrop_fill_desc,
                cx,
            ),
            self.backdrop_blur_row(cx),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.choice_pairs(
                "cover-upscale",
                cover_upscale_label(),
                &[
                    (crate::i18n::s().common.off, "off"),
                    (s.cover_upscale_x2, "x2"),
                    (s.cover_upscale_x4, "x4"),
                ],
                cx,
            ),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.choice_pairs(
                "cover-engine",
                cover_engine_label(),
                &cover_engines(),
                cx,
            ),
            #[cfg(target_os = "linux")]
            self.cover_upscale_status(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.cover_batch_row(cx),
            self.toggle(
                "scrape-characters",
                s.scrape_characters,
                s.scrape_characters_desc,
                cx,
            ),
            self.toggle(
                "center-cover-text",
                s.center_wide_text,
                s.center_wide_text_desc,
                cx,
            ),
            // The SwiftUI-only display preferences (blurred cover
            // fill, fill style, detail layout) stay absent: this
            // renderer crops covers with object-fit so a fill never
            // shows, and implements one detail layout. They stay in
            // the shared preference schema and still affect the
            // SwiftUI app. Backdrop blur is a GPUI decode variant
            // driven by the `libraryBackdrop*` keys above.
            self.toggle(
                "motion",
                s.motion_title,
                s.motion_desc,
                cx,
            ),
            self.toggle(
                "lively",
                s.lively_title,
                s.lively_desc,
                cx,
            ),
        ]);
        self.section("library-prefs", s.library_title, rows, cx)
    }

    fn translation_entry_section(&self, cx: &Context<Self>) -> AnyElement {
        let s = &crate::i18n::s().settings;
        self.section(
            "translation-settings",
            s.translation_title,
            vec![
                col()
                    .overflow_hidden()
                    .rounded(px(RADIUS_MD))
                    .bg(rgba(energy_surface_bg()))
                    .border_1()
                    .border_color(rgba(energy_surface_border()))
                    .child(energy_ribbon(2.5, true))
                    .child(
                        col()
                            .p(px(theme::SPACE_2XL))
                            .gap(px(theme::SPACE_LG))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .items_start()
                                    .child(
                                        icon("sparkles", theme::ICON_MD)
                                            .mt(px(theme::SPACE_XXS))
                                            .text_color(rgb(module_translation_fg())),
                                    )
                                    .child(
                                        muted(s.translation_desc)
                                            .flex_1()
                                            .min_w_0()
                                            .line_height(relative(1.45)),
                                    ),
                            )
                            .child(
                                row().child(
                                    Button::new("translation-settings-open")
                                        .icon(icon("sparkles", theme::ICON_SM))
                                        .label(s.translation_open)
                                        .primary()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_translation_settings(cx)
                                        })),
                                ),
                            ),
                    )
                    .into_any_element(),
            ],
            cx,
        )
    }

    fn metadata_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let has_token = self.bangumi_token.has_token;
        let storage = self.bangumi_token.storage.clone();
        let message = self.bangumi_token.message.clone();
        let error = self.bangumi_token.error.clone();
        let health = self.bangumi_token.health.clone();
        let busy = self.bangumi_token.is_busy();
        let syncing_all = self.bangumi_token.syncing_all;
        let available = !self.demo && self.service_available("metadata.bangumiToken.set");
        let can_verify = !self.demo && self.service_available("metadata.bangumiToken.verify");
        let can_sync_all = !self.demo && self.service_available("metadata.bangumiSync.syncAll");
        let offline = self.offline();
        let badge = if !has_token {
            pill_badge(
                strings.translation.key_unset_badge,
                badge_bg(),
                warning_fg(),
                None,
            )
        } else {
            match &health {
                crate::bangumi_token::BangumiTokenHealth::Verifying => pill_badge(
                    s.bangumi_badge_verifying,
                    surface_container_high(),
                    subtext(),
                    None,
                ),
                crate::bangumi_token::BangumiTokenHealth::Valid {
                    username,
                    nickname,
                    can_read_collection,
                } => {
                    if *can_read_collection {
                        let display = if !username.is_empty() {
                            format!("@{username}")
                        } else if !nickname.is_empty() {
                            nickname.clone()
                        } else {
                            strings.translation.key_saved_badge.to_owned()
                        };
                        pill_badge(display, installed_bg(), installed_fg(), None)
                    } else {
                        pill_badge(
                            s.bangumi_badge_missing_scope,
                            badge_bg(),
                            warning_fg(),
                            None,
                        )
                    }
                }
                crate::bangumi_token::BangumiTokenHealth::AuthFailed { .. } => pill_badge(
                    s.bangumi_badge_auth_failed,
                    badge_bg(),
                    warning_fg(),
                    None,
                ),
                crate::bangumi_token::BangumiTokenHealth::Unknown
                | crate::bangumi_token::BangumiTokenHealth::TransientError(_) => pill_badge(
                    strings.translation.key_saved_badge,
                    installed_bg(),
                    installed_fg(),
                    None,
                ),
            }
        };
        let mut rows = vec![
            self.info(
                s.metadata_default_source,
                crate::onboarding::source_label(&self.metadata_preferences.default_source),
            ),
            muted(s.metadata_desc)
                .line_height(relative(1.45))
                .into_any_element(),
            row()
                .gap(px(theme::SPACE_MD))
                .child(
                    Button::new("metadata-preferences-open")
                        .icon(icon("wand-sparkles", theme::ICON_SM))
                        .label(s.metadata_adjust)
                        .disabled(!self.service_available("preferences.setMany"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_onboarding(false, cx)
                        })),
                )
                .child(
                    Button::new("welcome-reopen")
                        .label(s.metadata_guide)
                        .ghost()
                        .disabled(!self.service_available("preferences.setMany"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_onboarding(true, cx)
                        })),
                )
                .into_any_element(),
            row()
                .gap(px(theme::SPACE_MD))
                .items_center()
                .justify_between()
                .child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .items_center()
                        .child(icon("key-round", theme::ICON_SM).text_color(rgb(subtext())))
                        .child(s.bangumi_token_title)
                        .child(badge),
                )
                .child(
                    Button::new("bangumi-open-token-page")
                        .small()
                        .ghost()
                        .icon(icon("external-link", theme::ICON_XS))
                        .label(s.bangumi_open_token_page)
                        .on_click(|_, _, cx| {
                            cx.open_url(crate::bangumi_token::BANGUMI_TOKEN_PAGE_URL);
                        }),
                )
                .into_any_element(),
            muted(s.bangumi_token_desc)
                .line_height(relative(1.45))
                .into_any_element(),
            muted(s.bangumi_token_scope_tip)
                .line_height(relative(1.45))
                .into_any_element(),
        ];
        if available {
            let hint = if has_token {
                s.bangumi_token_hint_saved
            } else {
                s.bangumi_token_hint_empty
            };
            let storage_label = credential_storage_label(&storage);
            rows.push(
                muted(hint)
                    .line_height(relative(1.45))
                    .into_any_element(),
            );
            rows.push(
                muted(strings.translation.storage_secure_tip(storage_label))
                    .line_height(relative(1.45))
                    .into_any_element(),
            );
            let field = self.bangumi_token.input(window, cx);
            let empty = field.read(cx).value().trim().is_empty();
            rows.push(
                row()
                    .gap(px(theme::SPACE_MD))
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&field)))
                    .child(
                        Button::new("bangumi-token-save")
                            .small()
                            .label(s.bangumi_token_save)
                            .disabled(busy || empty)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.bangumi_token.save(&this.bridge, window, cx);
                                cx.notify();
                            })),
                    )
                    .when(has_token && can_verify, |row| {
                        row.child(
                            Button::new("bangumi-token-verify")
                                .small()
                                .ghost()
                                .label(s.bangumi_token_verify)
                                .disabled(busy || offline)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bangumi_token.verify(&this.bridge);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(has_token, |row| {
                        row.child(
                            Button::new("bangumi-token-remove")
                                .small()
                                .danger()
                                .label(s.bangumi_token_remove)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bangumi_token.remove(&this.bridge);
                                    cx.notify();
                                })),
                        )
                    })
                    .into_any_element(),
            );
            if let Some(message) = message {
                rows.push(
                    muted(message)
                        .text_color(rgb(installed_fg()))
                        .into_any_element(),
                );
            }
            if let Some(error) = error {
                rows.push(
                    muted(error)
                        .text_color(rgb(warning_fg()))
                        .into_any_element(),
                );
            }
            if has_token {
                rows.push(self.toggle(
                    "bangumi-auto-sync",
                    s.bangumi_auto_sync_title,
                    s.bangumi_auto_sync_desc,
                    cx,
                ));
                rows.push(self.toggle(
                    "bangumi-sync-rating",
                    s.bangumi_sync_rating_title,
                    s.bangumi_sync_rating_desc,
                    cx,
                ));
                rows.push(self.toggle(
                    "bangumi-sync-comment",
                    s.bangumi_sync_comment_title,
                    s.bangumi_sync_comment_desc,
                    cx,
                ));
                rows.push(self.toggle(
                    "bangumi-auto-playing",
                    s.bangumi_auto_playing_title,
                    s.bangumi_auto_playing_desc,
                    cx,
                ));
                rows.push(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .items_center()
                        .child(
                            Button::new("bangumi-sync-all-now")
                                .small()
                                .icon(icon("refresh-cw", theme::ICON_SM))
                                .label(if syncing_all {
                                    s.bangumi_syncing_all
                                } else {
                                    s.bangumi_sync_all_now
                                })
                                .disabled(syncing_all || offline || !can_sync_all)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sync_all_bangumi_status(cx);
                                })),
                        )
                        .when(syncing_all, |r| {
                            r.child(Spinner::new().with_size(px(14.)))
                        })
                        .into_any_element(),
                );
            }
        } else {
            rows.push(
                muted(s.bangumi_token_unavailable)
                    .line_height(relative(1.45))
                    .into_any_element(),
            );
        }
        self.section("metadata-preferences", s.metadata_title, rows, cx)
    }

    fn default_backend_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let current = self.default_execution_backend.clone();
        let label = default_backend_label(&current, &self.native_engines);
        let can_persist = self.service_available("preferences.set");
        let view = cx.entity().downgrade();
        let mut choices: Vec<(String, String)> = vec![(
            s.default_backend_wine.to_owned(),
            "wine".to_owned(),
        )];
        let hitode_available = self.adv_run_backend_installed();
        if hitode_available || current == "adv-run" {
            let hitode_label = if hitode_available {
                s.default_backend_hitode.to_owned()
            } else {
                format!("{} · {}", s.default_backend_hitode, s.default_backend_missing)
            };
            choices.push((hitode_label, "adv-run".to_owned()));
        }
        let known: std::collections::BTreeSet<String> = self
            .native_engines
            .iter()
            .map(|engine| engine.id.clone())
            .collect();
        for engine in &self.native_engines {
            let name = if engine.name.trim().is_empty() {
                engine.id.clone()
            } else {
                engine.name.clone()
            };
            let engine_label = if engine.available {
                name
            } else {
                format!("{name} · {}", s.default_backend_missing)
            };
            choices.push((engine_label, format!("native:{}", engine.id)));
        }
        if let Some(id) = current.strip_prefix("native:")
            && !known.contains(id)
        {
            choices.push((
                format!("{id} · {}", s.default_backend_missing),
                current.clone(),
            ));
        }
        let selected = current.clone();
        let picker = row()
            .py(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_2XL))
            .child(div().flex_1().min_w_0().child(s.default_backend_title))
            .child(
                Button::new("default-backend")
                    .label(format!("{label}  ⌄"))
                    .small()
                    .disabled(!can_persist)
                    .dropdown_menu(move |mut menu, _, _| {
                        menu = menu.scrollable(true);
                        for (choice_label, value) in choices.clone() {
                            let view = view.clone();
                            let checked = selected == value;
                            menu = menu.item(
                                PopupMenuItem::new(choice_label).checked(checked).on_click(
                                    move |_, _, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.set_default_execution_backend(&value, cx);
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    }),
            )
            .into_any_element();
        self.section(
            "default-backend",
            s.default_backend_title,
            vec![
                muted(s.default_backend_desc)
                    .line_height(relative(1.45))
                    .into_any_element(),
                picker,
            ],
            cx,
        )
    }

    fn runtime_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        self.section(
            "runtime",
            s.runtime_title,
            if self.service_available("setup.status") {
                vec![
                    self.info(
                        strings.common.status,
                        self.setup_status.as_ref().map_or_else(
                            || strings.common.unknown.to_owned(),
                            |status| {
                                if status.installed {
                                    status.version.clone().map_or_else(
                                        || strings.common.installed.to_owned(),
                                        |version| crate::i18n::s().settings.runtime_installed_version(&version),
                                    )
                                } else {
                                    strings.common.not_installed.to_owned()
                                }
                            },
                        ),
                    ),
                    row()
                        .py(px(theme::SPACE_SM))
                        .child(
                            Button::new("runtime-install")
                                .label(s.runtime_install_update)
                                .disabled(!self.service_available("setup.install"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.install_wine_runtime(cx)),
                                ),
                        )
                        .into_any_element(),
                ]
            } else {
                vec![self.info(s.current_service, s.service_file_host)]
            },
            cx,
        )
    }


    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn hitode_local_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let status = self.adv_run_status.as_ref();
        let mut rows = Vec::new();
        if !cfg!(target_arch = "aarch64") || status.is_some_and(|status| !status.supported) {
            rows.push(self.info(strings.common.status, s.hitode_local_unsupported));
            return self.section("hitode-runtime", s.hitode_runtime_title, rows, cx);
        }

        let saved = status.and_then(|status| status.custom_directory.as_deref());
        let status_text = match status {
            None => strings.common.unknown,
            Some(status) if status.installed => strings.common.installed,
            Some(_) if saved.is_some() => s.hitode_local_unavailable,
            Some(_) => strings.common.not_installed,
        };
        rows.push(self.info(strings.common.status, status_text));
        rows.push(self.info(s.hitode_source, if saved.is_some() {
            s.hitode_local_source
        } else {
            s.hitode_local_default
        }));
        if let Some(path) = saved {
            rows.push(self.info(s.hitode_local_directory, path.to_owned()));
        }
        if let Some(path) = status.and_then(|status| status.path.as_deref()) {
            rows.push(self.info(s.hitode_location, path.to_owned()));
        }
        rows.push(muted(s.hitode_local_description)
            .typ(theme::TypeRole::LabelLarge)
            .into_any_element());
        let unavailable = self.adv_run_busy
            || !self.service_available("setup.advrun.setDirectory");
        if let Some(status) = status.filter(|status| status.installed && saved.is_some()) {
            let path = status.custom_directory.clone();
            let enabled = status.win64;
            rows.push(
                row()
                    .gap(px(theme::SPACE_XL))
                    .child(div().flex_1().min_w_0()
                        .child(s.hitode_win64_label)
                        .child(muted(s.hitode_win64_hint).line_height(relative(1.4))))
                    .child(Switch::new("hitode-win64")
                        .accessibility_label(s.hitode_win64_label)
                        .checked(enabled)
                        .disabled(unavailable)
                        .on_change(cx.listener(move |this, _, _, cx| {
                            this.set_hitode_runtime_directory(path.clone(), Some(!enabled), cx);
                        })))
                    .into_any_element(),
            );
        }
        rows.push(
            row()
                .gap(px(theme::SPACE_XL))
                .flex_wrap()
                .child(
                    Button::new("hitode-select-directory")
                        .label(s.hitode_local_choose)
                        .disabled(unavailable || !self.service_available("system.choosePath"))
                        .on_click(cx.listener(|this, _, _, cx| this.choose_hitode_runtime_directory(cx))),
                )
                .child(
                    Button::new("hitode-reset-directory")
                        .label(s.hitode_local_reset)
                        .ghost()
                        .disabled(unavailable || saved.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.set_hitode_runtime_directory(None, None, cx))),
                )
                .child(
                    Button::new("hitode-refresh")
                        .label(strings.common.refresh)
                        .ghost()
                        .disabled(self.adv_run_busy || !self.service_available("setup.advrun.status"))
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_hitode_runtime(cx))),
                )
                .into_any_element()
        );
        self.section("hitode-runtime", s.hitode_runtime_title, rows, cx)
    }

    #[cfg(target_os = "macos")]
    fn hitode_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let status = self.adv_run_status.as_ref();
        if status.is_some_and(|status| status.custom_directory.is_some()) {
            return self.hitode_local_section(cx);
        }
        let mut rows = Vec::new();

        if self.adv_run_busy {
            let stage_label = match self.adv_run_install_stage.as_deref() {
                Some("checking") => strings.runtime.checking_launch,
                Some("downloading") => s.hitode_downloading_cli,
                Some("verifying" | "verifying_wine") => strings.dialogs.verifying_download,
                Some("downloading_wine") => strings.dialogs.downloading_wine_runtime,
                Some("installing") => strings.dialogs.extracting_and_installing_runtime,
                _ => s.hitode_working,
            };
            rows.push(
                row()
                    .gap(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_LG))
                    .child(Spinner::new().with_size(px(14.)))
                    .child(muted(stage_label))
                    .into_any_element(),
            );
            if let Some((received, total)) = self.adv_run_install_progress {
                if total > 0 {
                    let fraction = (received as f32 / total as f32).clamp(0., 1.);
                    rows.push(
                        div()
                            .h(px(6.))
                            .w_full()
                            .rounded(px(theme::RADIUS_XS))
                            .bg(rgba(crate::theme::hover_strong()))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(theme::RADIUS_XS))
                                    .bg(rgb(crate::theme::SUCCESS)),
                            )
                            .into_any_element(),
                    );
                }
                let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
                let text = if total > 0 {
                    format!(
                        "{:.0}%  ·  {:.1} / {:.1} MB",
                        (received as f64 / total as f64 * 100.0).min(100.0),
                        mib(received),
                        mib(total)
                    )
                } else {
                    format!("{:.1} MB", mib(received))
                };
                rows.push(
                    muted(text)
                        .typ(theme::TypeRole::LabelLarge)
                        .into_any_element(),
                );
            }
        }

        if let Some(remote_version) = self.adv_run_available_update.as_deref() {
            rows.push(
                muted(strings.state.hitode_update_available(remote_version))
                    .text_color(rgb(installed_fg()))
                    .typ(theme::TypeRole::LabelLarge)
                    .into_any_element(),
            );
        }

        if status.is_some_and(|status| !status.supported) {
            rows.push(self.info(strings.common.status, s.hitode_unsupported));
            return self.section("hitode-runtime", s.hitode_runtime_title, rows, cx);
        }

        let status_text = match status {
            None => strings.common.unknown.to_owned(),
            Some(status) if status.installed => status.version.clone().map_or_else(
                || strings.common.installed.to_owned(),
                |version| s.runtime_installed_version(&version),
            ),
            Some(_) => strings.common.not_installed.to_owned(),
        };
        rows.push(self.info(strings.common.status, status_text));

        if let Some(status) = status.filter(|st| st.managed || !st.installed) {
            let enabled = status.win64;
            rows.push(
                row()
                    .gap(px(theme::SPACE_XL))
                    .child(div().flex_1().min_w_0()
                        .child(s.hitode_win64_label)
                        .child(muted(s.hitode_managed_win64_hint).line_height(relative(1.4))))
                    .child(Switch::new("hitode-managed-win64")
                        .accessibility_label(s.hitode_win64_label)
                        .checked(enabled)
                        .disabled(self.adv_run_busy || !self.service_available("setup.advrun.setDirectory"))
                        .on_change(cx.listener(move |this, _, _, cx| {
                            this.set_hitode_runtime_directory(None, Some(!enabled), cx);
                        })))
                    .into_any_element(),
            );
        }
        if let Some(source) = status.and_then(|status| status.source.as_deref()) {
            let label = match source {
                "env" => s.hitode_source_env,
                "bundle" => s.hitode_source_bundle,
                "application-support" => s.hitode_source_managed,
                "path" => s.hitode_source_path,
                other => other,
            };
            rows.push(self.info(s.hitode_source, label));
        }
        if let Some(path) = status.and_then(|status| status.path.clone()) {
            rows.push(
                row()
                    .gap(px(theme::SPACE_3XL))
                    .py(px(theme::SPACE_LG))
                    .items_start()
                    .child(div().flex_1().min_w_0().child(s.hitode_location))
                    .child(muted(path).max_w(relative(0.65)).truncate())
                    .into_any_element(),
            );
        }

        let download_ready = status.is_some_and(|status| status.download_configured);
        let has_managed = status.is_some_and(|status| status.managed || status.managed_installed);

        let mut buttons = row()
            .py(px(theme::SPACE_SM))
            .gap(px(theme::SPACE_XL))
            .child(
                Button::new("hitode-install")
                    .label(s.hitode_install_update)
                    .disabled(
                        self.adv_run_busy
                            || !download_ready
                            || !self.service_available("setup.advrun.install"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.install_hitode_runtime(cx))),
            )
            .child(
                Button::new("hitode-check-update")
                    .label(s.hitode_check_update)
                    .disabled(
                        self.adv_run_busy
                            || !download_ready
                            || !self.service_available("setup.advrun.checkUpdate"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.check_hitode_update(cx))),
            )
            .child(
                Button::new("hitode-refresh")
                    .label(strings.common.refresh)
                    .ghost()
                    .disabled(
                        self.adv_run_busy || !self.service_available("setup.advrun.status"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_hitode_runtime(cx))),
            );
        if has_managed {
            if self.adv_run_confirm_remove {
                buttons = buttons
                    .child(
                        Button::new("hitode-remove-confirm")
                            .label(strings.common.confirm)
                            .danger()
                            .disabled(
                                self.adv_run_busy
                                    || !self.service_available("setup.advrun.remove"),
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.remove_hitode_runtime(cx)),
                            ),
                    )
                    .child(
                        Button::new("hitode-remove-cancel")
                            .label(strings.common.cancel)
                            .ghost()
                            .disabled(self.adv_run_busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adv_run_confirm_remove = false;
                                cx.notify();
                            })),
                    );
            } else {
                buttons = buttons.child(
                    Button::new("hitode-remove")
                        .label(s.hitode_remove_managed)
                        .danger()
                        .disabled(
                            self.adv_run_busy
                                || !self.service_available("setup.advrun.remove"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.adv_run_confirm_remove = true;
                            cx.notify();
                        })),
                );
            }
        }
        if self.service_available("setup.advrun.setDirectory") {
            buttons = buttons.child(
                Button::new("hitode-select-directory")
                    .label(s.hitode_local_choose)
                    .ghost()
                    .disabled(self.adv_run_busy || !self.service_available("system.choosePath"))
                    .on_click(cx.listener(|this, _, _, cx| this.choose_hitode_runtime_directory(cx))),
            );
            rows.push(muted(s.hitode_local_description).typ(theme::TypeRole::LabelLarge).into_any_element());
        }
        rows.push(buttons.into_any_element());

        if status.is_some_and(|status| !status.download_configured) {
            let repository = status
                .map(|status| status.repository.as_str())
                .filter(|repository| !repository.is_empty())
                .unwrap_or("daydalek/hitode");
            rows.push(
                muted(s.hitode_release_unpublished(repository))
                    .typ(theme::TypeRole::LabelLarge)
                    .into_any_element(),
            );
        }

        self.section("hitode-runtime", s.hitode_runtime_title, rows, cx)
    }

    fn app_update_progress(&self, stage: crate::app_update::Stage) -> AnyElement {
        use crate::app_update::{Format, Stage};
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let (step, label) = match stage {
            Stage::Checking => (0, s.app_update_checking),
            Stage::Checksums => (1, s.app_update_checksums),
            Stage::Downloading { .. } => (2, s.app_update_downloading),
            Stage::Verifying => (3, strings.dialogs.verifying_download),
            Stage::Preparing => (4, s.app_update_preparing),
        };
        let mut header = row()
            .gap(px(theme::SPACE_MD))
            .child(Spinner::new().with_size(px(16.)))
            .child(div().flex_1().typ(TypeRole::LabelLarge).font_weight(FontWeight::SEMIBOLD).child(label));
        if step > 0 {
            let steps = match self.installed_app.as_ref().map(|app| app.format) {
                Some(Format::Deb | Format::Rpm) => 3,
                _ => 4,
            };
            header = header.child(muted(format!("{step} / {steps}")));
        }
        let mut card = col()
            .w_full()
            .p(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgba(accent_subtle_bg()))
            .child(header);
        if let Stage::Downloading { received, total } = stage && total > 0 {
            let fraction = received as f64 / total as f64;
            let mb = |bytes: u64| bytes as f64 / 1_000_000.;
            card = card
                .child(
                    div().w_full().h(px(6.)).rounded_full().bg(rgba(theme::hover_strong()))
                        .child(div().h_full().w(relative(fraction as f32)).rounded_full().bg(rgb(ACCENT))),
                )
                .child(
                    row().justify_between()
                        .child(muted(format!("{:.1} / {:.1} MB", mb(received), mb(total))))
                        .child(muted(format!("{}%", (fraction * 100.) as u64)).text_color(rgb(text()))),
                );
        }
        card.child(muted(s.app_update_background)).into_any_element()
    }

    fn network_section(&mut self, cx: &Context<Self>) -> AnyElement {
        if self.app_update.stage.is_none() {
            self.app_update.reset_if_package_missing();
        }
        let s = &crate::i18n::s().settings;
        let mut content = vec![
            self.toggle("offline", s.offline_mode, s.offline_mode_desc, cx),
            self.toggle(
                "updates",
                s.check_updates,
                if self.toggle_available("updates") {
                    ""
                } else {
                    s.check_updates_unavailable
                },
                cx,
            ),
            self.toggle("app-updates", s.check_app_updates, s.check_app_updates_desc, cx),
            row()
                .gap(px(theme::SPACE_MD))
                .child(
                    Button::new("check-app-update")
                        .label(s.app_update_check_now)
                        .disabled(!self.can_check_app_update())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check_app_update(false);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ];
        if let Some(stage) = self.app_update.stage && !self.offline() {
            content.push(self.app_update_progress(stage));
        } else if !self.offline() {
            if let Some(version) = &self.app_update.version {
                let ready = self.app_update.prepared.is_some();
                let status = if ready { s.app_update_ready(version) } else { s.app_update_available(version) };
                content.push(self.info(s.app_update_title, status));
                if let Some(download) = &self.app_update.downloaded {
                    if let Some(command) = self.installed_app.as_ref().and_then(|app| app.format.package_command(&download.path)) {
                        content.push(self.info(s.app_update_package, command));
                    } else if self.app_update.pending.is_some() {
                        content.push(row().child(Spinner::new().with_size(px(16.))).into_any_element());
                    } else if !ready {
                        content.push(row().child(
                            Button::new("retry-app-update")
                                .label(crate::i18n::s().common.retry)
                                .on_click(cx.listener(|this, _, _, cx| this.prepare_app_update(cx))),
                        ).into_any_element());
                    } else if self.setup_installing || self.runtime.any_active() {
                        content.push(self.info(s.app_update_title, s.app_update_wine_busy));
                    } else {
                        content.push(row().child(
                            Button::new("install-app-update")
                                .label(s.app_update_quit_install)
                                .on_click(cx.listener(|this, _, window, cx| this.install_app_update(window, cx))),
                        ).into_any_element());
                    }
                } else {
                    content.push(row().child(
                        Button::new("download-app-update")
                            .label(s.app_update_download)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.download_app_update();
                                cx.notify();
                            })),
                    ).into_any_element());
                }
            }
            if let Some(message) = &self.app_update.message {
                content.push(self.info(s.app_update_title, message.clone()));
            }
        }
        if self.installed_app.is_none() {
            content.push(self.info(s.app_update_title, s.app_update_unsupported));
        }
        self.section("network", s.network_title, content, cx)
    }

    #[cfg(not(target_os = "linux"))]
    fn gptk_section(&self, cx: &Context<Self>) -> AnyElement {
        if self.setup_status.as_ref().is_some_and(|s| !s.apple_silicon) {
            return div().into_any_element();
        }
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let status = self.gptk_status.as_ref();
        let installed = status.is_some_and(|s| s.installed);
        let capable = status.is_some_and(|s| s.capable);
        let version = status
            .and_then(|s| s.version.clone())
            .unwrap_or_else(|| strings.common.unknown.into());
        let unverified = status.is_some_and(|s| s.unverified);
        let error = status.and_then(|s| s.error.clone());

        let mut rows = Vec::new();

        if self.gptk_importing {
            rows.push(
                row()
                    .gap(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_LG))
                    .child(Spinner::new().with_size(px(14.)))
                    .child(muted(s.gptk_importing))
                    .into_any_element(),
            );
        } else if installed {
            rows.push(self.info(s.gptk_d3dmetal_version, version));
            if unverified || error.is_some() {
                rows.push(
                    muted(error.unwrap_or_else(|| s.gptk_unverified_default.into()))
                        .typ(theme::TypeRole::BodyMedium)
                        .into_any_element(),
                );
            }
            rows.push(
                row()
                    .py(px(theme::SPACE_SM))
                    .gap(px(theme::SPACE_XL))
                    .child(
                        Button::new("gptk-reimport")
                            .label(s.gptk_import_btn)
                            .disabled(self.gptk_importing)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_gptk_image(cx))),
                    )
                    .child(
                        Button::new("gptk-remove")
                            .label(s.gptk_remove_btn)
                            .disabled(self.gptk_importing)
                            .on_click(cx.listener(|this, _, _, cx| this.remove_gptk(cx))),
                    )
                    .into_any_element(),
            );
        } else {
            rows.push(self.info(strings.common.status, s.gptk_not_imported));
            rows.push(
                row()
                    .py(px(theme::SPACE_SM))
                    .child(
                        Button::new("gptk-import")
                            .label(s.gptk_import_btn)
                            .disabled(self.gptk_importing)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_gptk_image(cx))),
                    )
                    .into_any_element(),
            );
        }

        let footer_text = if capable {
            s.gptk_capable_footer
        } else {
            s.gptk_incapable_footer
        };
        rows.push(muted(footer_text).typ(theme::TypeRole::LabelLarge).into_any_element());

        self.section("gptk", "Game Porting Toolkit", rows, cx)
    }
}

impl WhiskyApp {
    /// Custom Wine engines: registered external engine trees. The managed row is
    /// immutable — install/update lives in the Wine runtime section — and
    /// removal only drops the registration, never the files.
    fn engines_section(&self, cx: &Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let mut rows = Vec::new();

        if self.service_available("wine.engines.list") {
            for engine in &self.wine_engines {
                let mut status = if engine.managed {
                    s.engine_managed.to_owned()
                } else if engine.available {
                    // Detection never launches the engine, so a version is
                    // known only when the tree ships metadata.
                    match &engine.version {
                        Some(version) => crate::i18n::s().settings.engine_registered(version),
                        None => s.engine_registered_unknown_ver.to_owned(),
                    }
                } else {
                    strings.common.unavailable.to_owned()
                };
                if !engine.architectures.is_empty() {
                    status = format!("{status} · {}", engine.architectures.join("/"));
                }
                rows.push(self.info(engine.name.clone(), status));
                if let Some(reason) = &engine.error {
                    rows.push(muted(reason.clone()).typ(theme::TypeRole::LabelLarge).into_any_element());
                }
                // Static detection cannot prove a feature works — list what
                // the tree carries unverified and what it lacks entirely.
                let unverified: Vec<&str> = engine
                    .features
                    .iter()
                    .filter(|feature| feature.state == "unverified")
                    .map(|feature| crate::i18n::config::engine_feature_label(&feature.id))
                    .collect();
                let unavailable: Vec<&str> = engine
                    .features
                    .iter()
                    .filter(|feature| feature.state == "unavailable")
                    .map(|feature| crate::i18n::config::engine_feature_label(&feature.id))
                    .collect();
                if !unverified.is_empty() || !unavailable.is_empty() {
                    let summary = crate::i18n::fmt::engine_features_summary(&unverified, &unavailable);
                    rows.push(
                        muted(summary)
                            .typ_leading(theme::TypeRole::LabelLarge)
                            .into_any_element(),
                    );
                }
                if !engine.managed {
                    rows.push(
                        muted(engine.path.clone()).typ(theme::TypeRole::LabelLarge).truncate().into_any_element(),
                    );
                    let id = engine.id.clone();
                    rows.push(
                        row()
                            .py(px(theme::SPACE_XS))
                            .child(
                                Button::new(format!("engine-remove:{id}"))
                                    .label(s.engine_remove_reg)
                                    .danger()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_wine_engine(&id, cx);
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }
            if let Some(error) = &self.wine_engines_error {
                rows.push(muted(crate::i18n::s().settings.engine_registry_read_failed(error)).into_any_element());
            }
            rows.push(
                row()
                    .py(px(theme::SPACE_SM))
                    .gap(px(theme::SPACE_XL))
                    .child(
                        Button::new("engine-register")
                            .label(s.engine_add_dir)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_wine_engine_directory(cx);
                            })),
                    )
                    .into_any_element(),
            );
            rows.push(
                #[cfg(not(target_os = "linux"))]
                muted(s.engines_footer_mac)
                    .typ_leading(theme::TypeRole::LabelLarge)
                    .into_any_element(),
                #[cfg(target_os = "linux")]
                muted(s.engines_footer_linux)
                    .typ_leading(theme::TypeRole::LabelLarge)
                    .into_any_element(),
            );
        } else {
            rows.push(self.info(s.current_service, s.engines_service_unavailable));
        }

        self.section("wine-engines", s.engines_title, rows, cx)
    }

    /// User-registered native engine runtimes (engine-agnostic, never bundled
    /// or downloaded by Maltoria). Removal only drops the registration.
    fn native_engines_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strings = crate::i18n::s();
        let s = &strings.settings;
        let mut rows = Vec::new();

        if self.service_available("native.engines.list") {
            let engines = self.native_engines.clone();
            let editing_id = self.editing_native_engine.clone();
            let edit_wd = self.native_engine_edit_wd.clone();

            if engines.is_empty() {
                rows.push(
                    muted(s.native_engine_empty)
                        .typ_leading(theme::TypeRole::LabelLarge)
                        .py(px(theme::SPACE_XS))
                        .into_any_element(),
                );
            }

            for engine in engines {
                let status = if !engine.available {
                    strings.common.unavailable.to_owned()
                } else if engine.quarantined {
                    s.native_engine_quarantined.to_owned()
                } else {
                    s.native_engine_ready.to_owned()
                };
                rows.push(self.info(engine.name.clone(), status));
                if let Some(reason) = &engine.error {
                    rows.push(
                        muted(reason.clone())
                            .typ(theme::TypeRole::LabelLarge)
                            .into_any_element(),
                    );
                }
                rows.push(
                    muted(engine.path.clone())
                        .typ(theme::TypeRole::LabelLarge)
                        .truncate()
                        .into_any_element(),
                );

                let id = engine.id.clone();
                if editing_id.as_deref() == Some(id.as_str()) {
                    let name_input = self.native_engine_input(
                        &format!("ne-name:{id}"),
                        &engine.name,
                        s.native_engine_name_placeholder,
                        window,
                        cx,
                    );
                    let args_input = self.native_engine_input(
                        &format!("ne-args:{id}"),
                        &engine.arguments_template,
                        "--project-dir {game_dir}",
                        window,
                        cx,
                    );
                    let save_id = id.clone();
                    let wd_game_selected = edit_wd != "engineDir";
                    rows.push(
                        col()
                            .gap(px(theme::SPACE_SM))
                            .py(px(theme::SPACE_SM))
                            .child(
                                col()
                                    .gap(px(theme::SPACE_XS))
                                    .child(muted(s.native_engine_name_label).typ(theme::TypeRole::LabelLarge))
                                    .child(Input::new(&name_input)),
                            )
                            .child(
                                col()
                                    .gap(px(theme::SPACE_XS))
                                    .child(muted(s.native_engine_args_label).typ(theme::TypeRole::LabelLarge))
                                    .child(Input::new(&args_input))
                                    .child(
                                        muted(s.native_engine_args_hint("{game_dir}, {executable}, {game_name}, {data_dir}"))
                                            .typ_leading(theme::TypeRole::LabelLarge),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .items_center()
                                    .child(muted(s.native_engine_wd_label).typ(theme::TypeRole::LabelLarge))
                                    .child(
                                        crate::controls::filter_chip(
                                            SharedString::from(format!("ne-wd-game:{id}")),
                                            s.native_engine_wd_game,
                                            wd_game_selected,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.native_engine_edit_wd = "gameDir".to_owned();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        crate::controls::filter_chip(
                                            SharedString::from(format!("ne-wd-engine:{id}")),
                                            s.native_engine_wd_engine,
                                            !wd_game_selected,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.native_engine_edit_wd = "engineDir".to_owned();
                                            cx.notify();
                                        })),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .pt(px(theme::SPACE_XS))
                                    .child(
                                        Button::new(format!("native-engine-save:{save_id}"))
                                            .label(strings.common.save)
                                            .primary()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_edit_native_engine(&save_id, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(format!("native-engine-cancel:{id}"))
                                            .label(strings.common.cancel)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_edit_native_engine(cx);
                                            })),
                                    ),
                            )
                            .into_any_element(),
                    );
                } else {
                    let wd_label = if engine.working_directory_mode == "engineDir" {
                        s.native_engine_wd_engine
                    } else {
                        s.native_engine_wd_game
                    };
                    let summary = format!(
                        "{} · {}: {}",
                        engine.arguments_template, s.native_engine_wd_label, wd_label
                    );
                    rows.push(
                        muted(summary)
                            .typ(theme::TypeRole::LabelLarge)
                            .truncate()
                            .into_any_element(),
                    );
                    let edit_btn_id = id.clone();
                    let remove_btn_id = id.clone();
                    rows.push(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XS))
                            .child(
                                Button::new(format!("native-engine-edit:{edit_btn_id}"))
                                    .label(s.native_engine_edit_btn)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.start_edit_native_engine(&edit_btn_id, cx);
                                    })),
                            )
                            .child(
                                Button::new(format!("native-engine-remove:{remove_btn_id}"))
                                    .label(s.engine_remove_reg)
                                    .danger()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_native_engine(&remove_btn_id, cx);
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }

            if let Some(error) = &self.native_engines_error {
                rows.push(
                    muted(s.engine_registry_read_failed(error))
                        .into_any_element(),
                );
            }

            rows.push(
                row()
                    .py(px(theme::SPACE_SM))
                    .gap(px(theme::SPACE_XL))
                    .child(
                        Button::new("native-engine-register")
                            .label(s.native_engine_add_btn)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_native_engine_binary(cx);
                            })),
                    )
                    .into_any_element(),
            );
            rows.push(
                muted(s.native_engines_footer)
                    .typ_leading(theme::TypeRole::LabelLarge)
                    .into_any_element(),
            );
        } else {
            rows.push(self.info(s.current_service, s.native_engines_service_unavailable));
        }

        self.section("native-engines", s.native_engines_title, rows, cx)
    }
}

fn default_backend_label(value: &str, engines: &[crate::bridge::dto::NativeEngineDto]) -> String {
    let strings = crate::i18n::s();
    let s = &strings.settings;
    if value == "adv-run" {
        return s.default_backend_hitode.to_owned();
    }
    if let Some(id) = value.strip_prefix("native:") {
        return engines
            .iter()
            .find(|engine| engine.id == id)
            .map(|engine| {
                if engine.name.trim().is_empty() {
                    engine.id.clone()
                } else {
                    engine.name.clone()
                }
            })
            .unwrap_or_else(|| id.to_owned());
    }
    s.default_backend_wine.to_owned()
}
