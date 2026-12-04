//! A small welcome flow, also reused by the source preferences entry point.
use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{prelude::*, *};
use serde_json::json;

use crate::controls::{AutoFocusButton, col, muted, row};
use crate::onboarding::{CATEGORIES, COMPLETED, Onboarding, category_label, source_label};
use crate::state::WhiskyApp;
use crate::theme::surface_border;
use crate::theme;
use crate::controls::TypeExt;

impl WhiskyApp {
    pub(crate) fn open_onboarding(&mut self, welcome: bool, cx: &mut Context<Self>) {
        self.onboarding = Some(Onboarding::new(self.metadata_preferences.clone(), welcome));
        cx.notify();
    }

    fn save_onboarding(&mut self, skip: bool, cx: &mut Context<Self>) {
        let Some(state) = &mut self.onboarding else {
            return;
        };
        if state.saving {
            return;
        }
        let mut values = if skip {
            // Skipping is an explicit no-scraping choice, not consent to defaults.
            state.draft.enabled_sources.clear();
            state.draft.values()
        } else {
            state.draft.values()
        };
        if state.welcome {
            values[COMPLETED] = json!(true);
        }
        state.saving = true;
        state.error = None;
        self.metadata_sources_explicit = true;
        self.bridge.save_metadata_preferences(values, true);
        cx.notify();
    }

    fn onboarding_source_menu(
        &self,
        category: Option<&'static str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let state = self.onboarding.as_ref().expect("visible onboarding");
        let selected = category
            .map(|key| {
                state
                    .draft
                    .category_sources
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or("inherit")
            })
            .unwrap_or(&state.draft.default_source);
        let strings = crate::i18n::s();
        let persisted = self.metadata_preferences.enabled_sources.clone();
        let selected = selected.to_owned();
        let listed = crate::onboarding::listed_sources(
            crate::i18n::locale(),
            &persisted,
            Some(&selected),
        );
        let label = listed
            .iter()
            .find(|id| **id == selected)
            .map(|id| source_label(id))
            .unwrap_or(strings.onboarding.follow_default);
        let view = cx.entity().downgrade();
        Button::new(format!(
            "onboarding-source-{}",
            category.unwrap_or("default")
        ))
        .label(format!("{label}  ⌄"))
        .disabled(state.saving)
        .dropdown_menu(move |mut menu, _, _| {
            let follow_default = crate::i18n::s().onboarding.follow_default;
            let listed = crate::onboarding::listed_sources(
                crate::i18n::locale(),
                &persisted,
                Some(&selected),
            );
            let choices = category
                .map(|_| vec![("inherit", follow_default)])
                .unwrap_or_default()
                .into_iter()
                .chain(listed.into_iter().map(|id| (id, source_label(id))));
            for (id, label) in choices {
                // Only providers with a character endpoint may be selected.
                if category == Some("characters") && !["inherit", "bangumi", "vndb", "nextmoe"].contains(&id) {
                    continue;
                }
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if let Some(state) = &mut this.onboarding {
                            if state.saving {
                                return;
                            }
                            if let Some(category) = category {
                                if id == "inherit" {
                                    state.draft.category_sources.remove(category);
                                } else {
                                    state
                                        .draft
                                        .category_sources
                                        .insert(category.into(), id.into());
                                }
                            } else {
                                state.draft.default_source = id.into();
                            }
                        }
                        cx.notify();
                    });
                }));
            }
            menu
        })
        .into_any_element()
    }

    pub(crate) fn onboarding_view(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strings = crate::i18n::s();
        let state = self.onboarding.as_ref().expect("visible onboarding");
        let introduction = state.welcome && state.step == 0;
        let mut content = col().gap(px(theme::SPACE_2XL));
        if state.welcome {
            content = content.child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .child(
                        div()
                            .h(px(4.))
                            .w(px(if introduction { 36. } else { 18. }))
                            .rounded_full()
                            .bg(if introduction {
                                rgb(crate::theme::ACCENT)
                            } else {
                                rgb(crate::theme::energy_violet())
                            }),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w(px(if introduction { 18. } else { 36. }))
                            .rounded_full()
                            .bg(if introduction {
                                rgba(crate::theme::card_border())
                            } else {
                                rgb(crate::theme::ACCENT).into()
                            }),
                    ),
            );
        }
        if introduction {
            let steps = [
                (
                    "package",
                    crate::theme::accent_fg(),
                    strings.onboarding.step1_title,
                    strings.onboarding.step1_desc,
                ),
                (
                    "wand-sparkles",
                    crate::theme::energy_violet(),
                    strings.onboarding.step2_title,
                    strings.onboarding.step2_desc,
                ),
                (
                    "languages",
                    crate::theme::energy_cyan(),
                    strings.onboarding.step3_title,
                    strings.onboarding.step3_desc,
                ),
            ];
            content = content
                .child(
                    div()
                        .typ(theme::TypeRole::DisplayMedium)
                        .font_weight(FontWeight::BOLD)
                        .child(strings.onboarding.welcome_title),
                )
                .child(
                    muted(strings.onboarding.welcome_sub)
                        .line_height(relative(1.6)),
                )
                .child(col().gap(px(theme::SPACE_LG)).children(steps.into_iter().map(
                    |(icon_name, hue, title, desc)| {
                        row()
                            .items_start()
                            .gap(px(theme::SPACE_XL))
                            .p(px(theme::SPACE_2XL))
                            .rounded(px(crate::theme::RADIUS_MD))
                            .bg(rgb(crate::theme::surface_container()))
                            .border_1()
                            .border_color(rgba(crate::theme::card_border()))
                            .child(
                                div()
                                    .size(px(32.))
                                    .rounded_full()
                                    .bg(rgb(hue).opacity(0.16))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(crate::controls::icon(icon_name, theme::ICON_LG).text_color(rgb(hue))),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(theme::SPACE_XS))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(title),
                                    )
                                    .child(muted(desc).line_height(relative(1.45))),
                            )
                    },
                )))
                .child(muted(strings.onboarding.welcome_note));
        } else {
            content = content
                .child(
                    div()
                        .typ(theme::TypeRole::DisplayMedium)
                        .font_weight(FontWeight::BOLD)
                        .child(strings.onboarding.choose_sources_title),
                )
                .child(muted(strings.onboarding.choose_sources_desc).line_height(relative(1.5)))
                .child(
                    row()
                        .justify_between()
                        .px(px(theme::SPACE_2XL))
                        .py(px(theme::SPACE_LG))
                        .rounded(px(crate::theme::RADIUS_MD))
                        .bg(rgb(crate::theme::surface_container()))
                        .border_1()
                        .border_color(rgba(crate::theme::card_border()))
                        .child(strings.onboarding.default_source)
                        .child(self.onboarding_source_menu(None, cx)),
                )
                .child(muted(strings.onboarding.sources_legend).typ(theme::TypeRole::LabelLarge))
                .child(
                    Button::new("onboarding-expand")
                        .label(if state.expanded {
                            strings.onboarding.collapse_categories
                        } else {
                            strings.onboarding.expand_categories
                        })
                        .ghost()
                        .disabled(state.saving)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(state) = &mut this.onboarding {
                                state.expanded = !state.expanded;
                            }
                            cx.notify();
                        })),
                );
            if state.expanded {
                let mut cat_card = col()
                    .gap(px(theme::SPACE_MD))
                    .p(px(theme::SPACE_2XL))
                    .rounded(px(crate::theme::RADIUS_MD))
                    .bg(rgb(crate::theme::surface_container()))
                    .border_1()
                    .border_color(rgba(crate::theme::card_border()));
                for (category, _) in CATEGORIES {
                    cat_card = cat_card.child(
                        row()
                            .justify_between()
                            .child(category_label(category))
                            .child(self.onboarding_source_menu(Some(category), cx)),
                    );
                }
                content = content
                    .child(cat_card)
                    .child(muted(strings.onboarding.characters_support_note).typ(theme::TypeRole::LabelLarge));
            }
            let mut sources = row().gap(px(theme::SPACE_MD)).flex_wrap();
            let listed = crate::onboarding::listed_sources(
                crate::i18n::locale(),
                &self.metadata_preferences.enabled_sources,
                None,
            );
            for id in listed {
                let label = source_label(id);
                let selected = state
                    .draft
                    .enabled_sources
                    .iter()
                    .any(|source| source == id);
                sources = sources.child(crate::controls::selectable_pill(
                    format!("onboarding-enabled-{id}"),
                    label,
                    selected,
                    state.saving,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(state) = &mut this.onboarding {
                            if state
                                .draft
                                .enabled_sources
                                .iter()
                                .any(|source| source == id)
                            {
                                state.draft.enabled_sources.retain(|source| source != id);
                            } else {
                                state.draft.enabled_sources.push(id.into());
                            }
                        }
                        cx.notify();
                    }),
                ));
            }
            content = content
                .child(muted(strings.onboarding.allowed_platforms).typ(theme::TypeRole::LabelLarge))
                .child(sources)
                .child(
                    muted(if state.draft.enabled_sources.is_empty() {
                        strings.onboarding.scraping_paused_note
                    } else {
                        strings.onboarding.search_note
                    })
                    .typ_leading(theme::TypeRole::LabelLarge),
                );
        }
        if let Some(error) = &state.error {
            content = content.child(muted(crate::i18n::s().onboarding.dialog_save_failed(error)));
        }
        let mut footer = row().gap(px(theme::SPACE_MD)).justify_end();
        if state.welcome {
            footer = footer.child(
                Button::new("onboarding-skip")
                    .label(strings.onboarding.skip_scraping)
                    .ghost()
                    .disabled(state.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.save_onboarding(true, cx))),
            );
        } else {
            footer = footer.child(
                Button::new("onboarding-cancel")
                    .label(strings.common.cancel)
                    .ghost()
                    .disabled(state.saving)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.onboarding = None;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                    })),
            );
        }
        if introduction {
            footer = footer.child(
                AutoFocusButton::new(
                    "onboarding-next",
                    Button::new("onboarding-next")
                        .label(strings.onboarding.next_choose_sources)
                        .primary()
                        .disabled(state.saving)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(state) = &mut this.onboarding {
                                state.step = 1;
                            }
                            cx.notify();
                        })),
                )
                .when_focusable(!state.saving),
            );
        } else {
            if state.welcome {
                footer = footer.child(
                    Button::new("onboarding-back")
                        .label(strings.common.previous_step)
                        .ghost()
                        .disabled(state.saving)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(state) = &mut this.onboarding {
                                state.step = 0;
                            }
                            cx.notify();
                        })),
                );
            }
            footer = footer.child(
                AutoFocusButton::new(
                    "onboarding-save",
                    Button::new("onboarding-save")
                        .label(if state.saving {
                            strings.common.saving
                        } else if state.welcome {
                            strings.onboarding.start_using
                        } else {
                            strings.common.save
                        })
                        .primary()
                        .disabled(state.saving)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_onboarding(false, cx);
                            this.focus_handle.focus(window, cx);
                        })),
                )
                .when_focusable(!state.saving),
            );
        }
        let scroll = self.preview.form_scroll_handle("onboarding-scroll");
        let viewport = div()
            .id("onboarding-scroll")
            .w_full()
            .min_h_0()
            .track_scroll(&scroll)
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(theme::SPACE_4XL))
            .child(content);
        div()
            .absolute()
            .inset_0()
            .size_full()
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .bg(rgba(crate::theme::overlay()))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                col()
                    .occlude()
                    .overflow_hidden()
                    .w(px(580_f32.min(width - 32.)))
                    .max_h(px(height - 32.))
                    .bg(rgb(crate::theme::surface_container_low()))
                    .rounded(px(crate::theme::RADIUS_XL))
                    .border_1()
                    .border_color(rgba(crate::theme::energy_surface_border()))
                    .shadow_xl()
                    .child(crate::controls::energy_ribbon(3.5, true))
                    .child(self.modal_auto_scroll("onboarding-scroll", viewport, &scroll))
                    .child(
                        footer
                            .flex_shrink_0()
                            .px(px(theme::SPACE_4XL))
                            .py(px(theme::SPACE_2XL))
                            .bg(rgb(crate::theme::surface_container()))
                            .border_t_1()
                            .border_color(rgba(surface_border())),
                    ),
            )
            .into_any_element()
    }
}
