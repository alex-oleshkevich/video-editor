use gpui::{App, Hsla, px, rgb, rgba};
use gpui_component::{Theme, ThemeMode};

pub const FONT: &str = "Golos Text";

/// The rem of gpui-component: 28 high controls, 12 text and 14 titles of dialogs and tooltips.
const REM_SIZE: f32 = 14.0;

pub fn text() -> Hsla {
    rgb(0xF4F4F5).into()
}

pub fn muted() -> Hsla {
    rgb(0xA1A1A6).into()
}

pub fn background() -> Hsla {
    rgb(0x161617).into()
}

pub fn surface() -> Hsla {
    rgb(0x1E1E20).into()
}

pub fn raised() -> Hsla {
    rgb(0x262628).into()
}

pub fn track() -> Hsla {
    rgb(0x3A3A3C).into()
}

pub fn wave() -> Hsla {
    rgb(0x6E6E73).into()
}

pub fn accent() -> Hsla {
    rgb(0x4C8DFF).into()
}

/// What the agent touches in the editor, and nothing else.
pub fn agent() -> Hsla {
    rgb(0xB79CFF).into()
}

pub fn line() -> Hsla {
    rgba(0xFFFFFF12).into()
}

pub fn shade() -> Hsla {
    rgba(0x00000099).into()
}

pub fn white() -> Hsla {
    rgb(0xFFFFFF).into()
}

pub fn black() -> Hsla {
    rgb(0x000000).into()
}

pub fn init(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);

    let theme = Theme::global_mut(cx);
    theme.font_family = FONT.into();
    theme.font_size = px(REM_SIZE);
    theme.background = background();
    theme.foreground = text();
    theme.muted_foreground = muted();
    theme.caret = text();
    theme.selection = accent().opacity(0.4);
}
