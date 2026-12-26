//! Small reusable controls.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, DragMoveEvent, ElementId,
    EmptyView, MouseButton, Pixels, Point, SharedString, Stateful, Window, canvas, div, prelude::*,
    px, relative,
};

use super::theme;

/// Visual weight of a button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Normal,
    /// A selected option.
    Active,
}

/// A clickable button. Disabled buttons ignore clicks.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: ButtonStyle,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let filled = style != ButtonStyle::Normal;
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(if filled {
            theme::accent()
        } else {
            theme::border()
        })
        .bg(if filled {
            theme::accent()
        } else {
            theme::raised()
        })
        .text_color(if filled {
            theme::on_accent()
        } else {
            theme::text()
        })
        .child(label.into())
        .map(|this| {
            if enabled {
                this.cursor_pointer()
                    .when(!filled, |this| this.hover(|s| s.bg(theme::hover())))
                    .active(|s| s.opacity(0.8))
                    .on_click(on_click)
            } else {
                this.opacity(0.4)
            }
        })
}

/// A row of mutually exclusive options.
pub fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    selected: T,
    on_select: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = Rc::new(on_select);
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .children(options.iter().enumerate().map(|(i, &(value, label))| {
            let on_select = Rc::clone(&on_select);
            let style = if value == selected {
                ButtonStyle::Active
            } else {
                ButtonStyle::Normal
            };
            button((id, i), label, style, true, move |_, window, cx| {
                on_select(&value, window, cx);
            })
        }))
}

/// An on/off switch with a label.
pub fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    enabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_none()
                .w(px(34.0))
                .h(px(18.0))
                .p(px(2.0))
                .rounded_full()
                .flex()
                .when(on, |this| this.justify_end())
                .bg(if on { theme::accent() } else { theme::track() })
                .child(div().size(px(14.0)).rounded_full().bg(theme::knob())),
        )
        .child(label.into())
        .map(|this| {
            if enabled {
                this.cursor_pointer()
                    .on_click(move |_, window, cx| on_change(&!on, window, cx))
            } else {
                this.opacity(0.4)
            }
        })
}

/// Drag payload; identifies the slider that is being dragged.
struct SliderDrag(ElementId);

/// A horizontal slider. `value` and the reported position are in `0.0..=1.0`.
pub fn slider(
    id: impl Into<ElementId>,
    value: f32,
    on_change: impl Fn(&f32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let value = value.clamp(0.0, 1.0);
    let on_change = Rc::new(on_change);
    // Filled in during layout, read by the mouse handler of the same frame.
    let track = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let position = |mouse: Point<Pixels>, bounds: Bounds<Pixels>| {
        ((mouse.x - bounds.left()) / bounds.size.width.max(px(1.0))).clamp(0.0, 1.0)
    };

    div()
        .id(id.clone())
        .relative()
        .flex_1()
        .min_w(px(120.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .cursor_pointer()
        .child({
            let track = Rc::clone(&track);
            canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full()
        })
        .child(
            div()
                .w_full()
                .h(px(6.0))
                .rounded_full()
                .bg(theme::hover())
                .child(
                    div()
                        .h_full()
                        .w(relative(value))
                        .rounded_full()
                        .bg(theme::accent()),
                ),
        )
        .child(
            div()
                .absolute()
                .left(relative(value))
                .ml(px(-7.0))
                .size(px(14.0))
                .rounded_full()
                .border_1()
                .border_color(theme::border())
                .bg(theme::knob()),
        )
        .on_mouse_down(MouseButton::Left, {
            let on_change = Rc::clone(&on_change);
            move |event, window, cx| {
                on_change(&position(event.position, track.get()), window, cx);
            }
        })
        .on_drag(SliderDrag(id.clone()), |_, _, _, cx| cx.new(|_| EmptyView))
        .on_drag_move::<SliderDrag>(move |event: &DragMoveEvent<SliderDrag>, window, cx| {
            // Every slider sees every drag; react only to our own.
            if event.drag(cx).0 == id {
                on_change(&position(event.event.position, event.bounds), window, cx);
            }
        })
}

/// A slider with a label on the left and its value on the right.
pub fn labelled_slider(label: &'static str, value: String, slider: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(px(120.0))
                .text_color(theme::muted())
                .child(label),
        )
        .child(slider)
        .child(div().flex_none().w(px(76.0)).text_right().child(value))
}

/// A row with a caption and a control.
pub fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(px(110.0))
                .text_color(theme::muted())
                .child(label),
        )
        .child(control)
}

/// A titled card.
pub fn panel(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .child(div().text_base().child(title))
}

/// Secondary explanatory text.
pub fn hint(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(text.into())
        .into_any_element()
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .text_color(theme::text())
            .text_xs()
            .font_family("Segoe UI")
            .child(self.0.clone())
    }
}

/// Text that appears while the pointer rests on an element.
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}
