use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use editor_core::{
    CaptionStyle, ColorAdjustment, ColorInfo, Matrix, PixelLayout, Rotation, TextPose, Title,
    TitleId, TitleStyle, Transfer, VideoFrame,
};
use editor_render::{CaptionLayer, Compositor, FrameScene, Output, Picture, RenderedFrame};

const WIDTH: u32 = 1080;
const HEIGHT: u32 = 1920;
const SHOWN_WIDTH: u32 = 648;
const SHOWN_HEIGHT: u32 = 1152;
const CAPTION: &str = "Молоко вливаем тонкой струйкой";

fn frame(
    path: PathBuf,
    layout: PixelLayout,
    matrix: Matrix,
    transfer: Transfer,
) -> Result<VideoFrame> {
    let mut luma = fs::read(&path).with_context(|| format!("no {}", path.display()))?;
    let sample_bytes = if layout == PixelLayout::P010 { 2 } else { 1 };
    let chroma = luma.split_off((WIDTH * HEIGHT) as usize * sample_bytes);

    Ok(VideoFrame {
        width: WIDTH,
        height: HEIGHT,
        layout,
        color: ColorInfo {
            matrix,
            transfer,
            is_full_range: false,
        },
        rotation: Rotation::None,
        ticks: 0,
        luma,
        chroma,
    })
}

fn title(text: &str, style: TitleStyle, center_y: i32, scale_percent: u32) -> Title {
    Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 1,
        text: text.to_owned(),
        style,
        center_x: 500,
        center_y,
        scale_percent,
        look: Default::default(),
        track: 0,
        animation: Default::default(),
    }
}

fn main() -> Result<()> {
    let folder = PathBuf::from(
        std::env::args()
            .nth(1)
            .context("usage: gallery <dir with photo.nv12 and hdr.p010 (HLG), both 1080x1920>")?,
    );
    let photo = frame(
        folder.join("photo.nv12"),
        PixelLayout::Nv12,
        Matrix::Bt709,
        Transfer::Sdr,
    )?;
    let hdr = frame(
        folder.join("hdr.p010"),
        PixelLayout::P010,
        Matrix::Bt2020,
        Transfer::Hlg,
    )?;
    let mut compositor = Compositor::new()?;

    let mut save = |name: &str, scene: FrameScene| -> Result<()> {
        let rendered = compositor.render(&scene, SHOWN_WIDTH, SHOWN_HEIGHT, Output::Bgra8)?;
        let RenderedFrame::Bgra {
            width,
            height,
            bytes,
        } = rendered
        else {
            bail!("not a BGRA frame");
        };
        let mut ppm = format!("P6 {width} {height} 255\n").into_bytes();
        let (pixels, _) = bytes.as_chunks::<4>();
        ppm.extend(
            pixels
                .iter()
                .flat_map(|&[blue, green, red, _]| [red, green, blue]),
        );

        Ok(fs::write(folder.join(format!("{name}.ppm")), ppm)?)
    };
    let scene = |frame, color| FrameScene {
        effect_layers: Vec::new(),
        progress_bar: None,
        picture: Some(Picture {
            frame,
            color,
            filter: None,
            effect: None,
            layout: None,
        }),
        incoming: None,
        seconds: 0.0,
        overlays: Vec::new(),
        caption: None,
        titles: Vec::new(),
    };
    let neutral = ColorAdjustment::default();

    save("neutral", scene(&photo, neutral))?;
    save("hdr-to-sdr", scene(&hdr, neutral))?;

    for (name, style, text, progress_percent) in [
        ("caption-plain", CaptionStyle::Plain, CAPTION, 0),
        ("caption-outline", CaptionStyle::Outline, CAPTION, 0),
        ("caption-plate", CaptionStyle::Plate, CAPTION, 0),
        (
            "caption-current-word",
            CaptionStyle::CurrentWord,
            CAPTION,
            40,
        ),
    ] {
        let mut shown = scene(&photo, neutral);
        shown.caption = Some(CaptionLayer {
            text,
            style,
            look: Default::default(),
            progress_percent,
            words_said: None,
            word_percent: 0,
            keys: Vec::new(),
            key_look: Default::default(),
            words_per_line: None,
            center_y: None,
        });
        save(name, shown)?;
    }

    for (name, title) in [
        (
            "title-large",
            title("Латте\nдома", TitleStyle::Large, 500, 145),
        ),
        (
            "title-plate",
            title("Рецепт дня", TitleStyle::Plate, 500, 100),
        ),
        (
            "title-spaced",
            title("доброе утро", TitleStyle::Spaced, 500, 100),
        ),
        (
            "title-outline",
            title("Помол", TitleStyle::Outline, 500, 100),
        ),
        (
            "title-step",
            title("шаг первый\nЗерно", TitleStyle::Step, 500, 100),
        ),
        (
            "title-underline",
            title("25 секунд", TitleStyle::Underline, 500, 100),
        ),
    ] {
        let mut shown = scene(&photo, neutral);
        shown.titles.push((&title, TextPose::default()));
        save(name, shown)?;
    }

    const LONG: &str = "Хороший кофе начинается с зерна, которое мелют прямо перед варкой, \
                        а воду берут чуть ниже кипения и льют тонкой струйкой по кругу";
    for progress_percent in [0, 60] {
        let mut shown = scene(&photo, neutral);
        shown.caption = Some(CaptionLayer {
            text: LONG,
            style: CaptionStyle::CurrentWord,
            look: Default::default(),
            progress_percent,
            words_said: None,
            word_percent: 0,
            keys: Vec::new(),
            key_look: Default::default(),
            words_per_line: None,
            center_y: None,
        });
        save(&format!("long-caption-{progress_percent}"), shown)?;

        let mut shown = scene(&photo, neutral);
        shown.caption = Some(CaptionLayer {
            text: LONG,
            style: CaptionStyle::Plate,
            look: Default::default(),
            progress_percent,
            words_said: None,
            word_percent: 0,
            keys: Vec::new(),
            key_look: Default::default(),
            words_per_line: None,
            center_y: None,
        });
        save(&format!("long-plate-{progress_percent}"), shown)?;
    }
    let big = title("Как сварить латте дома", TitleStyle::Large, 250, 250);
    let edge = title("У самого края кадра", TitleStyle::Plate, 1000, 200);
    let ring = title("Помол", TitleStyle::Outline, 600, 300);
    let mut shown = scene(&photo, neutral);
    shown.titles = [&big, &edge, &ring]
        .map(|title| (title, TextPose::default()))
        .to_vec();
    save("big-titles", shown)?;

    let mut turned = photo.clone();
    turned.rotation = Rotation::Clockwise90;
    save("rotated", scene(&turned, neutral))?;

    // Fine rings on a 4K picture: shrinking must turn them to even gray, not to new rings.
    let (zone_width, zone_height) = (2160, 3840);
    let mut zone = photo.clone();
    zone.width = zone_width;
    zone.height = zone_height;
    zone.luma = (0..zone_width * zone_height)
        .map(|index| {
            let x = (index % zone_width) as f32 - zone_width as f32 / 2.0;
            let y = (index / zone_width) as f32 - zone_height as f32 / 2.0;
            let phase = (x * x + y * y) * std::f32::consts::PI / (2.0 * zone_height as f32);
            (126.0 + 100.0 * phase.cos()) as u8
        })
        .collect();
    zone.chroma = vec![128; (zone_width * zone_height / 2) as usize];
    save("zone-plate", scene(&zone, neutral))?;

    let caption = CaptionLayer {
        text: CAPTION,
        style: CaptionStyle::Plain,
        look: Default::default(),
        progress_percent: 0,
        words_said: None,
        word_percent: 0,
        keys: Vec::new(),
        key_look: Default::default(),
        words_per_line: None,
        center_y: None,
    };
    let mut shown = scene(&photo, neutral);
    shown.caption = Some(caption);
    let mut exporter = Compositor::new()?;
    let exported = exporter.render(&shown, WIDTH, HEIGHT, Output::P010Hlg)?;
    let RenderedFrame::Yuv(exported) = exported else {
        bail!("not a YUV frame");
    };
    save("hdr-export-read-back", scene(&exported, neutral))?;

    for level in [-100, -30, 30, 100] {
        let adjustments = [
            (
                "brightness",
                ColorAdjustment {
                    brightness: level,
                    ..neutral
                },
            ),
            (
                "contrast",
                ColorAdjustment {
                    contrast: level,
                    ..neutral
                },
            ),
            (
                "saturation",
                ColorAdjustment {
                    saturation: level,
                    ..neutral
                },
            ),
            (
                "temperature",
                ColorAdjustment {
                    temperature: level,
                    ..neutral
                },
            ),
        ];
        for (name, color) in adjustments {
            save(&format!("{name}{level:+}"), scene(&photo, color))?;
        }
    }

    Ok(())
}
