//! Archive passwords are opaque Unicode text. The IME's provisional (marked)
//! spelling lives in the same GPUI buffer as committed text; it is not a
//! password until the platform has finished composition.
use super::*;
use gpui_kit::component::input::InputContentType;

pub(super) fn is_composing(field: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    field.update(cx, |input, cx| {
        input.marked_text_range(window, cx).is_some()
    })
}

pub(super) fn new_field<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<InputState> {
    let field = cx.new(|cx| InputState::new(window, cx).masked(true));
    // Change is emitted on committed edits (including paste), not on every
    // preedit update. Notify separately when composition starts or ends so
    // the parent's manual picker never displays matches for a partial edit.
    cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    let mut marked = false;
    cx.observe_in(&field, window, move |_, input, window, cx| {
        let next = is_composing(&input, window, cx);
        if next != marked {
            marked = next;
            cx.notify();
        }
    })
    .detach();
    field
}

pub(super) fn control(field: &Entity<InputState>) -> Input {
    // Even when explicitly revealed, do not expose the secret as an ordinary
    // text accessibility value or enable autocorrection.
    Input::new(field)
        .id("archive-password-input")
        .content_type(InputContentType::Password)
        .mask_toggle()
}

pub(super) fn committed_archive_password(
    field: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) -> Option<String> {
    if is_composing(field, window, cx) {
        return None;
    }
    // No trimming, normalization, conversion to ASCII or case folding.
    Some(field.read(cx).value().to_string())
}

pub(super) fn submit(
    app: &mut WhiskyApp,
    field: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<WhiskyApp>,
) {
    if app
        .cloud_archive_view
        .as_ref()
        .and_then(|v| v.passwords.field.as_ref())
        == Some(field)
        && let Some(password) = committed_archive_password(field, window, cx)
    {
        app.accept_archive_password(password, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{committed_archive_password, control, new_field, test_app_window};
    use gpui_kit::{
        AppContext, ClipboardItem, Context, Entity, EntityInputHandler, IntoElement, Render,
        TestAppContext, Window, WindowOptions, component::input::InputState,
    };

    struct PasswordForm(Entity<InputState>);
    impl Render for PasswordForm {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            control(&self.0)
        }
    }

    #[gpui_kit::test]
    fn archive_password_paste_and_reveal_preserve_value_and_accessibility_privacy(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let (handle, form) = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| PasswordForm(new_field(w, cx)))
            })
            .unwrap()
        });
        cx.update_window(handle, |_, w, cx| {
            let field = form.read(cx).0.clone();
            w.click("archive-password-input", cx);
            // Use the real widget shortcut and the test platform clipboard.
            let fixture = "  密码𠮷ｅ\u{301}！  ";
            cx.write_to_clipboard(ClipboardItem::new_string(fixture.into()));
            w.press("secondary-v", cx);
            assert_eq!(
                committed_archive_password(&field, w, cx).as_deref(),
                Some(fixture)
            );
            assert!(field.read(cx).presentation().is_masked());
            assert_eq!(w.find("archive-password-input").value(), None);
            w.click("toggle-mask", cx);
            assert!(!field.read(cx).presentation().is_masked());
            assert_eq!(w.find("archive-password-input").value(), None);
            assert_eq!(
                committed_archive_password(&field, w, cx).as_deref(),
                Some(fixture)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn archive_password_ime_keeps_unicode_candidates_out_of_submission(cx: &mut TestAppContext) {
        let win = test_app_window(cx);
        win.update(cx, |_, window, cx| {
            let field = new_field(window, cx);
            assert!(field.read(cx).presentation().is_masked());
            field.update(cx, |input, cx| {
                input.replace_text_in_range(None, " 𠮷", window, cx);
                input.replace_and_mark_text_in_range(None, "mi", Some(2..2), window, cx);
                input.replace_and_mark_text_in_range(None, "mi'ma", Some(5..5), window, cx);
            });
            assert!(committed_archive_password(&field, window, cx).is_none());
            field.update(cx, |input, cx| {
                input.replace_text_in_range(None, "密码", window, cx);
                // A paste-style text insertion, preserving a decomposed accent,
                // a full-width punctuation mark, and intentional trailing space.
                input.replace_text_in_range(None, "ｅ\u{301}！ ", window, cx);
            });
            assert_eq!(
                committed_archive_password(&field, window, cx).as_deref(),
                Some(" 𠮷密码ｅ\u{301}！ ")
            );
            field.update(cx, |input, cx| {
                // Platform replacement ranges are UTF-16, not UTF-8 bytes:
                // one space and the non-BMP character occupy three code units.
                input.replace_and_mark_text_in_range(Some(3..5), "xin", None, window, cx);
                input.replace_text_in_range(None, "新", window, cx);
                input.replace_and_mark_text_in_range(None, "quxiao", None, window, cx);
                input.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
            assert_eq!(
                committed_archive_password(&field, window, cx).as_deref(),
                Some(" 𠮷新ｅ\u{301}！ ")
            );
        })
        .unwrap();
    }
}
