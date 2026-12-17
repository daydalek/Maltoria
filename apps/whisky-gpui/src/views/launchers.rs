//! The dedicated launcher surface: storefront clients (Steam etc.) that used
//! to sit among the games. Each row launches the client and carries the
//! per-launcher "open when Whisky starts" switch persisted through
//! `launchers.setAutoStart`.

use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    switch::Switch,
};
use gpui_kit::{prelude::*, *};

use super::Command;
use crate::controls::*;
use crate::state::WhiskyApp;
use crate::theme;
use crate::controls::TypeExt;

impl WhiskyApp {
    /// `PreviewPage::Launchers`: every launcher entry across the bottles.
    pub(crate) fn launchers_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let indices = self.launchers();
        let strings = crate::i18n::s();
        let mut rows: Vec<AnyElement> = vec![row()
            .justify_end()
            .gap(px(theme::SPACE_MD))
            .child(
                Button::new("launchers-add-client")
                    .label(strings.launchers.add_client_ellipsis)
                    .outline()
                    .disabled(self.demo || !self.service_available("programs.pin"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.command(Command::AddClient, cx);
                    })),
            )
            .child(
                Button::new("launchers-install-client")
                    .label(strings.launchers.install_client_ellipsis)
                    .primary()
                    .disabled(self.demo || !self.service_available("programs.run"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.command(Command::InstallClient, cx);
                    })),
            )
            .into_any_element()];
        if indices.is_empty() {
            rows.push(
                muted(if self.demo {
                    strings.launchers.demo_empty
                } else {
                    strings.launchers.empty_desc
                })
                .line_height(relative(1.5))
                .into_any_element(),
            );
        }
        for index in indices {
            rows.push(self.launcher_row(index, cx));
        }
        let content = if rows.is_empty() {
            Vec::new()
        } else {
            vec![col().gap(px(theme::SPACE_LG)).children(rows).into_any_element()]
        };
        self.form(
            "launchers-scroll",
            vec![self.section("launchers", strings.library.launchers, content, cx)], cx,
        )
    }

    fn launcher_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let (title, container) = (game.title.clone(), game.container.clone());
        let bottle = self
            .bottles
            .get(game.bottle.checked_sub(1).unwrap_or(usize::MAX))
            .map(|bottle| bottle.name.clone())
            .unwrap_or_else(|| container.clone());
        let path = game
            .executable
            .as_ref()
            .or_else(|| game.folder_path.as_ref())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| game.id.clone());
        let needs_executable = game.needs_executable;
        let primary = self.primary_action(index);
        let auto_start = self.launcher_auto_start(index);
        let artwork = self.artwork(index).map(|path| {
            self.artwork_image(path)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        });
        row()
            .id(("launcher-card", index))
            .gap(px(theme::SPACE_2XL))
            .px(px(theme::SPACE_2XL))
            .py(px(theme::SPACE_2XL))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgb(theme::surface_container_low()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .hover(|s| {
                s.bg(rgb(theme::surface_container_high()))
                    .border_color(rgba(theme::energy_surface_border()))
            })
            .child(
                div()
                    .w(px(50.))
                    .h(px(50.))
                    .rounded(px(theme::RADIUS_SM))
                    .overflow_hidden()
                    .bg(rgba(theme::energy_surface_bg()))
                    .border_1()
                    .border_color(rgba(theme::energy_surface_border()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match artwork {
                        Some(image) => image,
                        None => icon("store", theme::ICON_2XL)
                            .text_color(rgb(theme::energy_violet()))
                            .into_any_element(),
                    }),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        div()
                            .typ(theme::TypeRole::TitleMedium)
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(muted(path).truncate().typ(theme::TypeRole::LabelLarge))
                    .child(
                        row().child(badge(
                            "package",
                            crate::i18n::s().library.container_prefix(&bottle),
                        )),
                    ),
            )
            .child(
                col()
                    .items_end()
                    .gap(px(theme::SPACE_MD))
                    .child(
                        Switch::new(("launcher-autostart", index))
                            .label(crate::i18n::s().launchers.autostart_switch)
                            .checked(auto_start)
                            .on_change(cx.listener(move |this, _, _, cx| {
                                this.command(Command::LauncherAutoStart(index), cx);
                            })),
                    )
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .when(needs_executable, |d| {
                                d.child(
                                    Button::new(("launcher-exe", index))
                                        .label(crate::i18n::s().launchers.choose_exe_ellipsis)
                                        .ghost()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.command(Command::Executable(index), cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new(("launcher-run", index))
                                    .label(primary.label)
                                    .primary()
                                    .disabled(!primary.enabled || primary.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.command(Command::Runtime(index), cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
