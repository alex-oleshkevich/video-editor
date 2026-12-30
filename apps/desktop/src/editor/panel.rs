use std::sync::Arc;

use editor_core::{FrameRate, Operation};
use gpui::{
    Context, Div, Entity, FontWeight, IntoElement, ObjectFit, ParentElement, RenderImage,
    ScrollHandle, Stateful, StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
    prelude::*, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::tooltip::Tooltip;

use crate::language::tr;
use crate::parts::{SlidePhase, Slider, icon, icon_button, plain_button, span_text};
use crate::projects::plural;
use crate::session::Session;
use crate::theme;

const TARGET_ICON: f32 = 16.0;

pub fn close_button() -> Stateful<Div> {
    let label = tr("Close the panel", "Закрыть панель");

    icon_button("close-panel", "close", label, theme::muted())
}

/// The title and the close button of a left panel.
pub fn panel_header(title: &'static str, session: &Entity<Session>) -> Div {
    let session = session.clone();
    let close = close_button().on_click(move |_, _, cx| {
        session.update(cx, |session, cx| session.show_panel(None, cx));
    });

    titled(title, close)
}

/// The top line of an area of the window.
pub fn titled(title: &'static str, close: impl IntoElement) -> Div {
    div()
        .mt(px(4.0))
        .pl(px(16.0))
        .pr(px(8.0))
        .h(px(36.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(close)
}

/// The header, what stays in sight under it and the scrolled content of most left panels.
pub fn panel_shell(
    title: &'static str,
    session: &Entity<Session>,
    scroll: &ScrollHandle,
    pinned: Option<Div>,
    content: impl IntoElement,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(panel_header(title, session))
        .children(pinned.map(|pinned| pinned.flex_none().px(px(16.0)).pt(px(8.0))))
        .child(div().flex_1().min_h_0().child(scrolled(
            title,
            scroll,
            div().px(px(16.0)).pt(px(8.0)).pb(px(16.0)).child(content),
        )))
}

/// What stays in sight under the scrolled content.
pub fn panel_footer(content: impl IntoElement) -> Div {
    div().flex_none().px(px(16.0)).py(px(12.0)).child(content)
}

pub fn scrolled(id: &'static str, scroll: &ScrollHandle, content: impl IntoElement) -> Div {
    div()
        .relative()
        .size_full()
        .child(
            div()
                .id(id)
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(content),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Always)),
        )
}

/// The line over the choices that says where one goes.
pub fn target_line(icon_name: &str, text: impl IntoElement, time: Option<String>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(icon(icon_name, px(TARGET_ICON), theme::text()))
        .child(div().flex_1().min_w_0().truncate().child(text))
        .children(time.map(|time| div().text_color(theme::muted()).child(time)))
}

pub fn range_target_line(frame_rate: FrameRate, (from, to): (i64, i64)) -> Div {
    let time = span_text(frame_rate, from, to);

    target_line("range", tr("To the range", "На отрезок"), Some(time))
}

/// Where a color, a filter or an effect goes: the selected effect layer, the range or the clips.
pub fn look_target_line(session: &Session) -> Div {
    let frame_rate = session.video().frame_rate;
    if let Some(layer) = session.selected_effect() {
        let text = tr("Effect layer", "Слой эффекта");
        let time = span_text(frame_rate, layer.start, layer.end());
        return target_line("effects", text, Some(time));
    }
    if let Some(range) = session.range() {
        return range_target_line(frame_rate, range);
    }

    let text = match session.picked_clips().len() {
        0 => tr("To the clip under the playhead", "На клип под бегунком").to_owned(),
        1 => tr("To the selected clip", "На выбранный клип").to_owned(),
        count => {
            let forms = [
                tr("clips", "клип"),
                tr("clips", "клипа"),
                tr("clips", "клипов"),
            ];
            format!("{} {count} {}", tr("To", "На"), plural(count as u64, forms))
        }
    };

    target_line("film", text, None)
}

/// A choice shown as a picture with its name under it.
pub fn sample_tile(
    name: &'static str,
    sample: Option<Arc<RenderImage>>,
    is_current: bool,
    width: f32,
    height: f32,
) -> Stateful<Div> {
    let picture = div()
        .relative()
        .w(px(width))
        .h(px(height))
        .rounded(px(8.0))
        .bg(theme::raised())
        .children(sample.map(|sample| {
            // An animated picture keeps its place only under an id.
            img(sample)
                .id("sample")
                .size_full()
                .rounded(px(8.0))
                .object_fit(ObjectFit::Cover)
        }))
        .when(is_current, |picture| {
            picture.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.0))
                    .border_2()
                    .border_color(theme::white()),
            )
        });
    let color = if is_current {
        theme::text()
    } else {
        theme::muted()
    };

    plain_button(name, name)
        .aria_selected(is_current)
        .w(px(width))
        .flex_col()
        .items_start()
        .gap(px(4.0))
        .text_size(px(11.0))
        .hover(|style| style.opacity(0.9))
        .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
        .child(picture)
        .child(
            div()
                .w_full()
                .line_height(px(16.0))
                .truncate()
                .text_color(color)
                .child(name),
        )
}

/// The name and the value over a slider.
pub fn labelled_slider(label: &'static str, value: String, slider: Slider) -> Div {
    div()
        .child(
            div()
                .h(px(16.0))
                .line_height(px(16.0))
                .flex()
                .justify_between()
                .child(label)
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::muted())
                        .child(value),
                ),
        )
        .child(slider)
}

/// The first move of a drag is a step of the history, the rest of it are not.
pub fn slide(
    session: &mut Session,
    operation: Operation,
    phase: SlidePhase,
    window: &mut Window,
    cx: &mut Context<Session>,
) {
    match phase {
        SlidePhase::Start => session.apply(operation, window, cx),
        SlidePhase::Move => session.apply_drag(operation, window, cx),
    }
}
