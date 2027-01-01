use std::borrow::Cow;

use anyhow::Result;
use editor_engine::FONT_FILES;
use gpui::{App, AssetSource, SharedString};

pub struct Assets;

macro_rules! icons {
    ($($name:literal),+ $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((
            concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../../../assets/icons/", $name, ".svg")),
        )),+];
    };
}

icons!(
    "align-center",
    "align-left",
    "align-right",
    "back",
    "bookmark",
    "captions",
    "chat",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "close",
    "color",
    "copy",
    "crop",
    "cursor",
    "cursor-edge",
    "download",
    "effects",
    "eye",
    "eye-off",
    "film",
    "fit",
    "folder",
    "full-screen",
    "history",
    "library",
    "lock",
    "lock-open",
    "magnet",
    "media",
    "merge",
    "mic",
    "minus",
    "mirror",
    "next-cut",
    "panel-bottom",
    "panel-left",
    "pause",
    "play",
    "plus",
    "previous-cut",
    "rainbow",
    "range",
    "redo",
    "rotate",
    "search",
    "settings",
    "send",
    "sliders",
    "sound",
    "speed",
    "spinner",
    "spinner-track",
    "split",
    "text",
    "transition",
    "trash",
    "undo",
    "volume",
    "volume-off",
    "warning",
    "window-close",
    "window-maximize",
    "window-minimize",
    "window-restore",
);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let icon = ICONS.iter().find(|(name, _)| *name == path);
        Ok(icon.map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let names = ICONS.iter().map(|(name, _)| *name);
        Ok(names
            .filter(|name| name.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

/// GPUI draws a variable font at its default weight, which is thin for these three: each has a bold
/// copy with only the letters of its name, for the list of fonts.
const NAME_FILES: [&[u8]; 3] = [
    include_bytes!("../../../assets/fonts/names/MontserratName.ttf"),
    include_bytes!("../../../assets/fonts/names/RubikName.ttf"),
    include_bytes!("../../../assets/fonts/names/NunitoName.ttf"),
];

#[cfg(not(target_os = "macos"))]
const EMOJI_FONT: Option<&[u8]> = Some(include_bytes!(
    "../../../assets/fonts/noto-color-emoji/NotoColorEmoji.ttf"
));

/// Core Graphics refuses this bitmap font from memory; macOS draws emoji with its own.
#[cfg(target_os = "macos")]
const EMOJI_FONT: Option<&[u8]> = None;

pub fn load_fonts(cx: &App) -> Result<()> {
    cx.text_system().add_fonts(
        FONT_FILES
            .into_iter()
            .chain(NAME_FILES)
            .chain(EMOJI_FONT)
            .map(Cow::Borrowed)
            .collect(),
    )
}
