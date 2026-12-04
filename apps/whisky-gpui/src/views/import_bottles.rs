//! Existing-prefix selection uses the same surface and controls as the bottle dialogs.
use crate::container_import::ImportState;
use crate::{controls::*, state::WhiskyApp, theme::*};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    switch::Switch,
};
use gpui_kit::{prelude::*, *};
use crate::theme;
use crate::controls::TypeExt;

impl WhiskyApp {
    pub(crate) fn begin_import_scan(&mut self, root: Option<String>, cx: &mut Context<Self>) {
        self.import_generation = self.import_generation.wrapping_add(1);
        self.import_bottles = Some(ImportState::scanning(self.import_generation, root.clone()));
        if matches!(
            self.bridge_status,
            crate::bridge::BridgeStatus::Connected { .. }
        ) {
            self.bridge
                .discover_containers(self.import_generation, root);
        } else {
            if let Some(state) = self.import_bottles.as_mut() {
                state.failed(
                    self.import_generation,
                    crate::i18n::s().import_bottles.bridge_disconnected.into(),
                );
            }
            self.bridge.retry();
        }
        cx.notify();
    }

    pub(crate) fn import_bottles_view(
        &mut self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strings = crate::i18n::s();
        let Some(state) = self.import_bottles.as_ref() else {
            return div().into_any_element();
        };
        let busy = state.importing;
        let loading = state.loading;
        let connected = matches!(
            self.bridge_status,
            crate::bridge::BridgeStatus::Connected { .. }
        );
        let request = state.request;
        let selected = state.selection();
        let root = state.root.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        if loading {
            rows.push(energy_banner(strings.import_bottles.scanning).into_any_element());
        } else if state.candidates.is_empty() && state.error.is_none() {
            rows.push(muted(strings.import_bottles.empty).into_any_element());
        }
        for candidate in &state.candidates {
            let path = candidate.path.clone();
            let is_selected = state.selected.contains(&candidate.path);
            rows.push(
                row()
                    .gap(px(theme::SPACE_XL))
                    .px(px(theme::SPACE_2XL))
                    .py(px(theme::SPACE_XL))
                    .rounded(px(RADIUS_MD))
                    .bg(if is_selected {
                        rgba(accent_subtle_bg())
                    } else {
                        rgb(surface_container()).into()
                    })
                    .border_1()
                    .border_color(rgba(if is_selected {
                        accent_subtle_border()
                    } else {
                        card_border()
                    }))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(candidate.name.clone()),
                            )
                            .child(muted(candidate.path.clone()).truncate()),
                    )
                    .child(
                        Switch::new(format!("candidate:{}", candidate.path))
                            .checked(is_selected)
                            .disabled(busy || loading)
                            .on_change(cx.listener(move |this, checked, _, cx| {
                                if let Some(state) = this.import_bottles.as_mut() {
                                    state.toggle(&path, *checked);
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = state.error.as_ref() {
            rows.insert(0, muted(error.clone()).into_any_element());
        }
        if let Some(count) = state.completed {
            rows.insert(
                0,
                muted(crate::i18n::s().import_bottles.import_added_count(count)).into_any_element(),
            );
        }
        let select_label = if state.candidates.len() > 128 {
            strings.import_bottles.select_first
        } else {
            strings.common.select_all
        };
        let count = selected.len();
        let no_candidates = state.candidates.is_empty();
        let pw = 740_f32.min(width - 48.);
        let ph = 620_f32.min(height - 48.);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(overlay()))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("import-bottles-dismiss")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !busy {
                            this.import_bottles = None;
                            this.focus_handle.focus(window, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(
                col()
                    .id("import-bottles-card")
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .absolute()
                    .left(px((width - pw) / 2.))
                    .top(px((height - ph) / 2.))
                    .w(px(pw))
                    .h(px(ph))
                    .rounded(px(RADIUS_XL))
                    .overflow_hidden()
                    .bg(rgb(surface_container_low()))
                    .border_1()
                    .border_color(rgba(surface_border()))
                    .shadow_xl()
                    .child(energy_ribbon(3., false))
                    .child(
                        row()
                            .flex_shrink_0()
                            .h(px(54.))
                            .px(px(theme::SPACE_4XL))
                            .gap(px(theme::SPACE_LG))
                            .border_b_1()
                            .border_color(rgba(surface_border()))
                            .child(icon("container", theme::ICON_LG).text_color(rgb(accent_fg())))
                            .child(
                                div()
                                    .flex_1()
                                    .typ(theme::TypeRole::TitleLarge)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(strings.import_bottles.title),
                            )
                            .child(
                                Button::new("import-bottles-close")
                                    .ghost()
                                    .small()
                                    .icon(icon("x", theme::ICON_MD))
                                    .tooltip(strings.common.close_esc)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_bottles = None;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        col()
                            .flex_shrink_0()
                            .px(px(theme::SPACE_4XL))
                            .py(px(theme::SPACE_2XL))
                            .gap(px(theme::SPACE_LG))
                            .child(
                                muted(
                                    root.clone()
                                        .unwrap_or_else(|| strings.import_bottles.default_root_desc.into()),
                                )
                                .truncate(),
                            )
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .flex_wrap()
                                    .child(
                                        Button::new("rescan-candidates")
                                            .label(strings.import_bottles.rescan)
                                            .disabled(busy || loading)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.begin_import_scan(root.clone(), cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("choose-scan-root")
                                            .label(strings.import_bottles.choose_scan_root)
                                            .disabled(busy || loading)
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.bridge.choose_path(
                                                    "discover-bottles",
                                                    "folder",
                                                    None,
                                                    None,
                                                    &[],
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new("choose-one-prefix")
                                            .label(strings.import_bottles.choose_bottle_dir)
                                            .disabled(busy || loading)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.import_bottles = None;
                                                this.focus_handle.focus(window, cx);
                                                this.bridge.choose_path(
                                                    "import-bottle",
                                                    "folder",
                                                    None,
                                                    None,
                                                    &[],
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("select-candidates")
                                            .label(select_label)
                                            .disabled(busy || loading || no_candidates)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(state) = this.import_bottles.as_mut() {
                                                    let paths = state
                                                        .candidates
                                                        .iter()
                                                        .take(128)
                                                        .map(|candidate| candidate.path.clone())
                                                        .collect::<Vec<_>>();
                                                    state.selected.clear();
                                                    for path in paths {
                                                        state.toggle(&path, true);
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(self.flex_scroll(
                        "candidate-import-list",
                        col().w_full().px(px(theme::SPACE_4XL)).pb(px(theme::SPACE_2XL)).gap(px(theme::SPACE_MD)).children(rows),
                    ))
                    .child(
                        row()
                            .flex_shrink_0()
                            .justify_end()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_4XL))
                            .py(px(theme::SPACE_2XL))
                            .bg(rgb(surface_container()))
                            .border_t_1()
                            .border_color(rgba(surface_border()))
                            .child(
                                Button::new("close-candidates")
                                    .label(strings.common.close)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_bottles = None;
                                        this.focus_handle.focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("import-candidates")
                                    .label(if busy {
                                        strings.import_bottles.importing.to_owned()
                                    } else {
                                        crate::i18n::s().import_bottles.import_selected_button(count)
                                    })
                                    .primary()
                                    .disabled(busy || loading || count == 0 || !connected)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !matches!(
                                            this.bridge_status,
                                            crate::bridge::BridgeStatus::Connected { .. }
                                        ) {
                                            if let Some(state) = this.import_bottles.as_mut() {
                                                state.failed(
                                                    request,
                                                    crate::i18n::s().import_bottles.bridge_disconnected.into(),
                                                );
                                            }
                                            this.bridge.retry();
                                            cx.notify();
                                            return;
                                        }
                                        if let Some(state) = this.import_bottles.as_mut() {
                                            state.importing = true;
                                            state.error = None;
                                        }
                                        this.bridge.import_candidates(request, selected.clone());
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
