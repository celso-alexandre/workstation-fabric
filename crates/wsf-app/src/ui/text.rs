//! The one-line text field: a context's name, a program's arguments, a theme's
//! name, a color. One is open at a time.

use std::ops::Range;

use gpui::{
    Bounds, Context, CursorStyle, Div, ElementInputHandler, EntityInputHandler, KeyDownEvent,
    Pixels, Point, Role, Stateful, UTF16Selection, Window, canvas, div, prelude::*,
};

use super::kit::{Kind, Type, Ui, eid, px};
use super::{EditFor, MainWindow, NameEdit};
use crate::field::NameText;
use crate::model::NameFor;
use crate::tr;

impl MainWindow {
    /// The name field with its Name label, the button that sends it, Cancel,
    /// and why the last name was refused.
    pub(super) fn name_row(
        &self,
        ui: &Ui,
        key: &str,
        submit: &str,
        can_send: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let Some(edit) = self.name.as_ref() else {
            return div();
        };
        let t = ui.t;
        let (label, _, _) = edit.name_for.field();
        let hint = match &edit.name_for {
            EditFor::Line(name_for) => name_for.hint(std::env::consts::OS),
            _ => None,
        };
        let field = self.name_field(ui, key, edit, window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_none().text_color(t.muted).child(label))
                    .child(field)
                    .child(
                        ui.button(
                            eid(format!("{key}-submit")),
                            submit.to_string(),
                            Kind::Primary,
                        )
                        .when(!can_send, |b| b.opacity(0.5))
                        .when(can_send, |b| {
                            b.on_click(
                                cx.listener(|this, _, window, cx| this.submit_name(window, cx)),
                            )
                        }),
                    )
                    .child(
                        ui.button(eid(format!("{key}-cancel")), tr!("Cancel"), Kind::Normal)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_name(window, cx)),
                            ),
                    ),
            )
            .when_some(hint, |d, hint| {
                d.child(ui.muted(eid(format!("{key}-hint")), hint))
            })
            .when_some(edit.error, |d, error| {
                d.child(
                    ui.text(eid(format!("{key}-error")), error)
                        .text_size(ui.size(Type::Small))
                        .text_color(t.bad),
                )
            })
    }

    /// The one-line text field: typed through GPUI's input handler (so input
    /// methods and dead keys work), Backspace, Enter sends, Escape cancels;
    /// the caret stays at the end. Registering the input handler from a
    /// canvas's paint follows GPUI's `examples/input.rs` (see `field.rs`).
    pub(super) fn name_field(
        &self,
        ui: &Ui,
        key: &str,
        edit: &NameEdit,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = ui.t;
        let focused = self.name_focus.is_focused(window);
        let text = edit.text.text.clone();
        let marked = edit.text.marked.clone().unwrap_or(text.len()..text.len());
        let composing = text[marked.clone()].to_string();
        let (before, after) = (
            text[..marked.start].to_string(),
            text[marked.end..].to_string(),
        );
        let (label, placeholder, _) = edit.name_for.field();
        let width = match edit.name_for {
            EditFor::Line(NameFor::Launch { .. }) => 460.,
            EditFor::Color => 112.,
            _ => 280.,
        };
        let entity = cx.entity();
        let focus = self.name_focus.clone();
        let input = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .id(eid(key.to_string()))
            .debug_selector(|| "text-field".into())
            .role(Role::TextInput)
            .aria_label(label)
            .aria_value(text.clone())
            .aria_placeholder(placeholder)
            .track_focus(&self.name_focus.clone().tab_stop(!ui.modal))
            .relative()
            .flex()
            .flex_shrink(1.)
            .min_w(px(60.))
            .items_center()
            // With the spacer at the end, a text longer than the field keeps
            // its end, where the caret is, in view.
            .justify_end()
            .overflow_hidden()
            .w(px(width))
            .h(px(36.))
            .px(px(10.))
            .rounded(ui.radius())
            .border_1()
            .border_color(if focused { t.focus } else { t.off })
            .when(focused, |d| d.border_2())
            .bg(t.bg)
            .cursor(CursorStyle::IBeam)
            .whitespace_nowrap()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.submit_name(window, cx),
                    "escape" => this.close_name(window, cx),
                    "backspace" => this.edit_name(window, cx, NameText::backspace),
                    "v" if event.keystroke.modifiers.secondary(cx) => {
                        let copied = cx.read_from_clipboard().and_then(|item| item.text());
                        if let Some(text) = copied {
                            // A color is pasted over the one that is there.
                            let color = matches!(
                                this.name.as_ref().map(|n| &n.name_for),
                                Some(EditFor::Color)
                            );
                            this.edit_name(window, cx, |t| {
                                let all = color.then(|| 0..t.len_utf16());
                                t.replace(all, text.trim(), false)
                            });
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(before)
            .when(!composing.is_empty(), |d| {
                d.child(div().underline().child(composing))
            })
            .child(after)
            .when(focused, |d| {
                d.child(div().flex_none().w(px(1.5)).h(px(17.)).bg(t.fg))
            })
            .when(text.is_empty(), |d| {
                d.child(div().text_color(t.muted).child(placeholder))
            })
            .child(div().flex_1())
            .child(input)
    }
}

/// The platform's text input (typing, input methods, dead keys) reaches the
/// name field of the Contexts page through this, while it has the focus.
impl EntityInputHandler for MainWindow {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.name.as_ref()?.text.text_for(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // The caret is always at the end.
        let end = self.name.as_ref()?.text.len_utf16();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.name.as_ref()?.text.marked_utf16()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_name(window, cx, |text| text.marked = None);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_name(window, cx, |t| t.replace(range, text, false));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_name(window, cx, |t| t.replace(range, text, true));
    }

    /// The whole field: input methods place their window beside it.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    /// No positioning with the mouse.
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
