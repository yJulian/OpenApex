//! Minimal single-line text input: typing, backspace, paste, clear and submit.
//!
//! The caret always sits at the end and IME composition is not supported. That is enough for
//! hex bytes and short display texts.

use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, KeyDownEvent, MouseButton, SharedString,
    Window, div, prelude::*, px,
};

use super::theme;

/// Longest accepted input; enough for a 643-byte report in hex.
const MAX_CHARS: usize = 4096;

/// Emitted by [`TextField`].
pub enum TextFieldEvent {
    Changed,
    /// Enter was pressed.
    Submitted,
}

/// The input entity.
pub struct TextField {
    focus: FocusHandle,
    text: String,
    placeholder: SharedString,
    monospace: bool,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub fn new(
        text: &str,
        placeholder: &'static str,
        monospace: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: text.to_owned(),
            placeholder: placeholder.into(),
            monospace,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text.clear();
        self.append(text, cx);
    }

    fn append(&mut self, text: &str, cx: &mut Context<Self>) {
        let room = MAX_CHARS.saturating_sub(self.text.chars().count());
        // Line breaks from pasted dumps become separators.
        self.text.extend(
            text.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(room),
        );
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        // AltGr arrives as Ctrl+Alt and produces characters such as '\' on many layouts.
        let shortcut = keystroke.modifiers.control && !keystroke.modifiers.alt;
        match keystroke.key.as_str() {
            "v" if shortcut => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.append(&text, cx);
                }
            }
            "c" if shortcut => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone()));
            }
            "backspace" if shortcut => {
                self.text.clear();
                self.changed(cx);
            }
            "backspace" => {
                self.text.pop();
                self.changed(cx);
            }
            "enter" => cx.emit(TextFieldEvent::Submitted),
            _ if shortcut => return,
            _ => match &keystroke.key_char {
                Some(text) if !text.chars().any(char::is_control) => {
                    let text = text.clone();
                    self.append(&text, cx);
                }
                _ => return,
            },
        }
        cx.stop_propagation();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let empty = self.text.is_empty();
        div()
            .id("text-field")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .flex()
            // Keep the end of long input, where the caret is, in view.
            .justify_end()
            .when(empty || self.text.len() < 60, |this| this.justify_start())
            .items_center()
            .w_full()
            .h(px(30.0))
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .rounded_md()
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::background())
            .cursor_text()
            .when(self.monospace, |this| this.font_family("Consolas"))
            .when(!empty, |this| {
                this.child(div().flex_none().child(self.text.clone()))
            })
            .when(focused, |this| {
                this.child(div().flex_none().w(px(1.0)).h(px(16.0)).bg(theme::accent()))
            })
            .when(empty, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_color(theme::muted())
                        .child(self.placeholder.clone()),
                )
            })
    }
}
