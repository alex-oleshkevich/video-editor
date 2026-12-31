use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, PoisonError};

use editor_core::{
    Background, Caption, CaptionId, CaptionStyle, CaptionWord, Clip, ColorAdjustment, ColorInfo,
    Crop, Effect, EffectKind, Filter, FilterKind, FrameRate, Framing, GreenScreen, Matrix, MediaId,
    Motion, Outline, Overlay, OverlayId, PixelLayout, Placement, ProgressBar, Project, Rotation,
    Shade, Sticker, StickerAppearance, StickerKind, TextEffect, TextLook, TextPose, Title, TitleId,
    TitleStyle, Transfer, TransitionKind, VideoFrame, apple_log_to_srgb, framed,
};
use editor_render::{
    Backdrop, CaptionLayer, ClipLayout, Compositor, FrameScene, Incoming, LayerLook, Output,
    OverlayPicture, Picture, RenderedFrame, SaidWords, TitleRuler, caption_layer, clip_corners,
    screen_color, sticker_frame,
};

const BARS: [[u8; 3]; 8] = [
    [255, 255, 255],
    [191, 191, 0],
    [0, 191, 191],
    [0, 191, 0],
    [191, 0, 191],
    [191, 0, 0],
    [0, 0, 191],
    [0, 0, 0],
];

// Fit shows the full source at scale 100 after the output format changes.
// GIVEN a 1920 × 1080 clip, whole or with its left half cropped and its center shifted
// WHEN the frame is 1080 × 1920, 1080 × 1080 or 1920 × 1080
// THEN the kept picture is centered and fits at its original aspect ratio
#[test]
fn fit_centers_the_kept_picture_in_three_formats() {
    let mut clip = Clip::new(MediaId::new(), 0, 30);
    let shifted = Placement {
        crop: Some(Crop {
            left: 500,
            ..Crop::default()
        }),
        center_x: Some(-592),
        scale_percent: Some(200),
        ..Placement::default()
    };

    for (width, height) in [(1080, 1920), (1080, 1080), (1920, 1080)] {
        for (start, kept_width) in [(Placement::default(), 1920.0), (shifted, 960.0)] {
            let Some(placement) = framed(Framing::Fit, start, (1920, 1080), (width, height)) else {
                panic!("fit should accept the picture");
            };
            clip.placement = Some(placement);
            let corners = clip_corners(
                &clip,
                &placement,
                0,
                FrameRate::THIRTY,
                (1920, 1080),
                width,
                height,
            );
            let zoom = (width as f32 / kept_width).min(height as f32 / 1080.0);
            let left = (width as f32 - kept_width * zoom) / 2.0;
            let top = (height as f32 - 1080.0 * zoom) / 2.0;
            assert!((corners[0].0 - left).abs() < 0.001);
            assert!((corners[0].1 - top).abs() < 0.001);
            assert!((corners[2].0 - (width as f32 - left)).abs() < 0.001);
            assert!((corners[2].1 - (height as f32 - top)).abs() < 0.001);
        }
    }
}

// A run without a graphics card draws on the processors, and there every device of every test
// fights for the same ones until a frame outlasts its wait. So one test draws at a time.
static DRAWING: Mutex<()> = Mutex::new(());

struct Alone {
    compositor: Compositor,
    // After the compositor: the device is gone before the next test begins.
    _turn: MutexGuard<'static, ()>,
}

impl Deref for Alone {
    type Target = Compositor;

    fn deref(&self) -> &Compositor {
        &self.compositor
    }
}

impl DerefMut for Alone {
    fn deref_mut(&mut self) -> &mut Compositor {
        &mut self.compositor
    }
}

fn compositor() -> Alone {
    // A test that failed leaves nothing behind that the next one reads.
    let turn = DRAWING.lock().unwrap_or_else(PoisonError::into_inner);

    Alone {
        compositor: Compositor::new().expect("a GPU"),
        _turn: turn,
    }
}

fn yuv([red, green, blue]: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = [red, green, blue].map(|value| f32::from(value) / 255.0);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;

    [
        (16.0 + 219.0 * y).round() as u8,
        (128.0 + 224.0 * (b - y) / 1.8556).round() as u8,
        (128.0 + 224.0 * (r - y) / 1.5748).round() as u8,
    ]
}

fn rgb(y: u8, cb: u8, cr: u8) -> [f32; 3] {
    let y = (f32::from(y) - 16.0) / 219.0;
    let cb = (f32::from(cb) - 128.0) / 224.0;
    let cr = (f32::from(cr) - 128.0) / 224.0;
    let r = y + 1.5748 * cr;
    let b = y + 1.8556 * cb;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;

    [r, g, b].map(|value| (value * 255.0).clamp(0.0, 255.0))
}

/// An SDR BT.709 picture with the colors `color(x, y)`, one chroma sample per 2x2 block.
fn frame(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 3]) -> VideoFrame {
    let mut luma = Vec::new();
    for y in 0..height {
        luma.extend((0..width).map(|x| yuv(color(x, y))[0]));
    }
    let mut chroma = Vec::new();
    for y in (0..height).step_by(2) {
        chroma.extend((0..width).step_by(2).flat_map(|x| {
            let [_, cb, cr] = yuv(color(x, y));
            [cb, cr]
        }));
    }

    VideoFrame {
        width,
        height,
        layout: PixelLayout::Nv12,
        color: ColorInfo {
            matrix: Matrix::Bt709,
            transfer: Transfer::Sdr,
            is_full_range: false,
        },
        rotation: Rotation::None,
        ticks: 0,
        luma,
        chroma,
    }
}

fn scene(frame: &VideoFrame) -> FrameScene<'_> {
    FrameScene {
        effect_layers: Vec::new(),
        progress_bar: None,
        picture: Some(Picture {
            frame,
            color: ColorAdjustment::default(),
            filter: None,
            effect: None,
            layout: None,
        }),
        incoming: None,
        seconds: 0.0,
        overlays: Vec::new(),
        caption: None,
        titles: Vec::new(),
    }
}

fn bgra(compositor: &mut Compositor, scene: &FrameScene, width: u32, height: u32) -> Vec<u8> {
    match compositor.render(scene, width, height, Output::Bgra8) {
        Ok(RenderedFrame::Bgra { bytes, .. }) => bytes,
        other => panic!("expected a BGRA frame, got {other:?}"),
    }
}

fn planes(
    compositor: &mut Compositor,
    scene: &FrameScene,
    width: u32,
    height: u32,
    output: Output,
) -> VideoFrame {
    match compositor.render(scene, width, height, output) {
        Ok(RenderedFrame::Yuv(frame)) => frame,
        other => panic!("expected a YUV frame, got {other:?}"),
    }
}

fn rgb_at(bytes: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * width + x) * 4) as usize;
    [bytes[at + 2], bytes[at + 1], bytes[at]]
}

// The progress bar fills on the last frame.
// GIVEN a black 64 by 64 frame and a white progress bar
// WHEN the first, middle and last frames of a five-frame video are rendered
// THEN the bar covers zero, 32 and 64 pixels of the row
#[test]
fn the_progress_bar_reaches_the_right_edge_on_the_last_frame() {
    let mut compositor = compositor();
    let picture = frame(64, 64, |_, _| [0; 3]);
    let mut scene = scene(&picture);
    let bar = ProgressBar {
        center_y: 500,
        height_percent: 2,
        color: 0xff_ffff,
    };

    for (frame, width) in [(0, 0), (2, 32), (4, 64)] {
        scene.progress_bar = Some((bar, ProgressBar::filled_width(frame, 5, 64)));
        let image = bgra(&mut compositor, &scene, 64, 64);
        let white = (0..64).filter(|&x| rgb_at(&image, 64, x, 32)[0] > 240);
        assert_eq!(white.count(), width);
    }
}

// A layer uses the clip effect shader after the clip is drawn.
// GIVEN a gray clip and a full-strength vignette
// WHEN the vignette is on the clip, in a layer, and then in both places
// THEN one pass gives the same picture either way and two passes darken the corner further
#[test]
fn a_layer_uses_the_same_effect_and_stacks_with_the_clip_effect() {
    let mut compositor = compositor();
    let picture = frame(64, 64, |_, _| [180; 3]);
    let effect = Effect {
        kind: EffectKind::Vignette,
        strength_percent: 100,
    };
    let mut scene = scene(&picture);
    scene.picture.as_mut().expect("picture").effect = Some(effect);
    let clipped = bgra(&mut compositor, &scene, 64, 64);

    scene.picture.as_mut().expect("picture").effect = None;
    scene.effect_layers.push(LayerLook {
        effect: Some(effect),
        ..LayerLook::default()
    });
    let layered = bgra(&mut compositor, &scene, 64, 64);
    assert_eq!(layered, clipped);

    scene.picture.as_mut().expect("picture").effect = Some(effect);
    let stacked = bgra(&mut compositor, &scene, 64, 64);
    assert!(rgb_at(&stacked, 64, 0, 0)[0] < rgb_at(&layered, 64, 0, 0)[0]);
}

// A layer filters like the clip does.
// GIVEN color bars in SDR BT.709
// WHEN the mono filter is on the clip, and then on a layer instead
// THEN the two pictures are within 2 levels of 255
#[test]
fn a_layer_with_a_filter_gives_the_picture_of_the_filtered_clip() {
    let mut compositor = compositor();
    let picture = frame(64, 64, |x, _| BARS[(x / 8) as usize]);
    let filter = Some(Filter {
        kind: FilterKind::Mono,
        strength_percent: 100,
    });
    let mut scene = scene(&picture);
    scene.picture.as_mut().expect("picture").filter = filter;
    let clipped = bgra(&mut compositor, &scene, 64, 64);

    scene.picture.as_mut().expect("picture").filter = None;
    scene.effect_layers.push(LayerLook {
        filter,
        ..LayerLook::default()
    });
    let layered = bgra(&mut compositor, &scene, 64, 64);

    let apart = clipped.iter().zip(&layered);
    assert!(apart.map(|(one, other)| one.abs_diff(*other)).max() <= Some(2));
}

// SDR pictures pass through unchanged.
// GIVEN a gray ramp over color bars in SDR BT.709 and a neutral color adjustment
// WHEN it is rendered to Bgra8 and to Nv12 at its own size
// THEN every patch comes back within 2 levels of 255
#[test]
fn gray_ramp_and_color_bars_round_trip() {
    let (width, height) = (512, 128);
    let color = |x: u32, y: u32| {
        if y < 64 {
            [(x / 2) as u8; 3]
        } else {
            BARS[(x / 64) as usize]
        }
    };
    let source = frame(width, height, color);
    let mut compositor = compositor();

    let preview = bgra(&mut compositor, &scene(&source), width, height);
    let export = planes(
        &mut compositor,
        &scene(&source),
        width,
        height,
        Output::Nv12,
    );

    let ramp = (0..width).step_by(2).map(|x| (x, 32));
    let bars = (0..8).map(|bar| (bar * 64 + 32, 96));
    for (x, y) in ramp.chain(bars) {
        let shown = rgb_at(&preview, width, x, y);
        for (shown, expected) in shown.iter().zip(color(x, y)) {
            assert!(
                shown.abs_diff(expected) <= 2,
                "preview at {x},{y}: {shown:?}"
            );
        }

        let luma = (y * width + x) as usize;
        let chroma = ((y / 2) * width + x / 2 * 2) as usize;
        assert!(
            export.luma[luma].abs_diff(source.luma[luma]) <= 2,
            "luma at {x},{y}"
        );
        assert!(
            export.chroma[chroma].abs_diff(source.chroma[chroma]) <= 2,
            "Cb at {x},{y}"
        );
        assert!(
            export.chroma[chroma + 1].abs_diff(source.chroma[chroma + 1]) <= 2,
            "Cr at {x},{y}"
        );
    }
}

// The preview and the export show the same picture.
// GIVEN a colored picture with a caption
// WHEN it is rendered to Bgra8 and to Nv12 at 1080x1920
// THEN the two differ by less than 2 levels on average
#[test]
fn preview_matches_export() {
    let (width, height) = (1080, 1920);
    let source = frame(width, height, |x, y| {
        [(x / 5) as u8, (y / 8) as u8, ((x + y) / 12) as u8]
    });
    let mut scene = scene(&source);
    scene.caption = Some(CaptionLayer {
        text: "Молоко вливаем тонкой струйкой",
        style: CaptionStyle::Plain,
        look: Default::default(),
        progress_percent: 0,
        words_said: None,
        word_percent: 0,
        keys: Vec::new(),
        key_look: Default::default(),
        words_per_line: None,
        center_y: None,
    });
    let mut compositor = compositor();

    let preview = bgra(&mut compositor, &scene, width, height);
    let export = planes(&mut compositor, &scene, width, height, Output::Nv12);

    let mut difference = 0.0;
    for y in 0..height {
        for x in 0..width {
            let chroma = ((y / 2) * width + x / 2 * 2) as usize;
            let exported = rgb(
                export.luma[(y * width + x) as usize],
                export.chroma[chroma],
                export.chroma[chroma + 1],
            );
            let shown = rgb_at(&preview, width, x, y);
            for (shown, exported) in shown.iter().zip(exported) {
                difference += f64::from((f32::from(*shown) - exported).abs());
            }
        }
    }
    let mean = difference / f64::from(width * height * 3);
    assert!(mean < 2.0, "mean difference {mean}");
}

// A phone video is turned upright.
// GIVEN a picture with red, green, blue and white quarters, clockwise from the top left
// WHEN it is rendered with each rotation
// THEN the colors move clockwise by that angle
#[test]
fn rotation_turns_the_corners_clockwise() {
    let [red, green, blue, white] = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [255, 255, 255]];
    let mut source = frame(64, 64, |x, y| match (x < 32, y < 32) {
        (true, true) => red,
        (false, true) => green,
        (false, false) => blue,
        (true, false) => white,
    });
    let mut compositor = compositor();

    // Top left, top right, bottom right, bottom left.
    let cases = [
        (Rotation::None, [red, green, blue, white]),
        (Rotation::Clockwise90, [white, red, green, blue]),
        (Rotation::Clockwise180, [blue, white, red, green]),
        (Rotation::Clockwise270, [green, blue, white, red]),
    ];
    for (rotation, expected) in cases {
        source.rotation = rotation;
        let shown = bgra(&mut compositor, &scene(&source), 64, 64);

        let corners = [(8, 8), (56, 8), (56, 56), (8, 56)];
        for ((x, y), expected) in corners.into_iter().zip(expected) {
            let shown = rgb_at(&shown, 64, x, y);
            for (shown, expected) in shown.iter().zip(expected) {
                assert!(
                    shown.abs_diff(expected) <= 3,
                    "{rotation:?} at {x},{y}: {shown}"
                );
            }
        }
    }
}

// SDR white does not dazzle in an HDR export.
// GIVEN a white SDR picture
// WHEN it is rendered to P010Hlg
// THEN its luma is the HLG signal of 203 nits, 0.75, which is 10-bit code 721
// AND the frame is marked BT.2020 HLG
#[test]
fn sdr_white_is_203_nits_in_hlg() {
    let source = frame(64, 64, |_, _| [255; 3]);
    let mut compositor = compositor();

    let export = planes(&mut compositor, &scene(&source), 64, 64, Output::P010Hlg);

    let code = |plane: &[u8]| u16::from_le_bytes([plane[0], plane[1]]) >> 6;
    assert!(
        code(&export.luma).abs_diff(721) <= 2,
        "luma {}",
        code(&export.luma)
    );
    assert!(
        code(&export.chroma).abs_diff(512) <= 2,
        "Cb {}",
        code(&export.chroma)
    );
    assert_eq!(export.layout, PixelLayout::P010);
    assert_eq!(export.color.matrix, Matrix::Bt2020);
    assert_eq!(export.color.transfer, Transfer::Hlg);
}

// A broken picture is refused and does not stop the compositor.
// GIVEN a picture whose luma plane is longer than its size says, as with row padding left in
// WHEN it is rendered
// THEN the call returns an error
// AND the next good picture renders
#[test]
fn a_picture_with_wrong_planes_is_refused() {
    let mut broken = frame(64, 64, |_, _| [0; 3]);
    broken.luma.extend([0; 64]);
    let mut compositor = compositor();

    assert!(
        compositor
            .render(&scene(&broken), 64, 64, Output::Bgra8)
            .is_err()
    );

    let good = frame(64, 64, |_, _| [0; 3]);
    bgra(&mut compositor, &scene(&good), 64, 64);
}

// GIVEN a gray picture that turns into a red one through each transition
// WHEN the transition has just begun, is half way and is almost over
// THEN the middle of the frame is still gray, then already red
// AND half way the frame is neither picture
#[test]
fn transitions_go_from_the_first_clip_to_the_second() {
    let gray = frame(96, 96, |_, _| [60; 3]);
    let red = frame(96, 96, |_, _| [191, 0, 0]);
    let mut compositor = compositor();
    let first = bgra(&mut compositor, &scene(&gray), 96, 96);
    let second = bgra(&mut compositor, &scene(&red), 96, 96);

    for kind in TransitionKind::ALL {
        let mut at = |progress| {
            let mut scene = scene(&gray);
            scene.incoming = Some(Incoming {
                picture: Picture {
                    frame: &red,
                    color: ColorAdjustment::default(),
                    filter: None,
                    effect: None,
                    layout: None,
                },
                kind,
                progress,
            });
            bgra(&mut compositor, &scene, 96, 96)
        };

        let [r, g, _] = rgb_at(&at(0.01), 96, 48, 48);
        assert!(r.abs_diff(g) < 20, "{kind:?} begins at {r},{g}");
        let half_way = at(0.5);
        assert!(half_way != first && half_way != second, "{kind:?} jumps");
        let [r, g, _] = rgb_at(&at(0.99), 96, 48, 48);
        assert!(r > 150 && g < 60, "{kind:?} ends at {r},{g}");
    }
}

// GIVEN a picture with a bright square
// WHEN it is drawn with each effect at full strength
// THEN every effect changes the picture, the same way each time
#[test]
fn effects_change_the_picture_and_repeat() {
    let source = frame(96, 96, |x, y| {
        if x < 40 && y < 40 {
            [240; 3]
        } else {
            [70, 60, 50]
        }
    });
    let mut compositor = compositor();
    let plain = bgra(&mut compositor, &scene(&source), 96, 96);

    for kind in EffectKind::ALL {
        let mut scene = scene(&source);
        if let Some(picture) = &mut scene.picture {
            picture.effect = Some(Effect {
                kind,
                strength_percent: 100,
            });
        }

        let changed = bgra(&mut compositor, &scene, 96, 96);
        assert!(changed != plain, "{kind:?} does nothing");
        assert!(
            changed == bgra(&mut compositor, &scene, 96, 96),
            "{kind:?} does not repeat"
        );
    }
}

// Each color value moves the picture the way its name says.
// GIVEN flat pictures of a dark, a middle, a light and a muted color
// WHEN one value of the color adjustment is raised to 100
// THEN the picture it is made for changes that way AND black and white stay where they are
#[test]
fn each_color_value_moves_the_picture_its_way() {
    let mut compositor = compositor();
    let mut shown = |source: [u8; 3], color: ColorAdjustment| {
        let source = frame(32, 32, |_, _| source);
        let mut scene = scene(&source);
        if let Some(picture) = &mut scene.picture {
            picture.color = color;
        }
        rgb_at(&bgra(&mut compositor, &scene, 32, 32), 32, 16, 16).map(i32::from)
    };
    let neutral = ColorAdjustment::default();
    let (dark, middle, light, muted) = ([64; 3], [128; 3], [192; 3], [150, 120, 110]);

    let rises = [
        (
            dark,
            ColorAdjustment {
                exposure: 100,
                ..neutral
            },
        ),
        (
            dark,
            ColorAdjustment {
                shadows: 100,
                ..neutral
            },
        ),
        (
            light,
            ColorAdjustment {
                highlights: 100,
                ..neutral
            },
        ),
        (
            light,
            ColorAdjustment {
                whites: 100,
                ..neutral
            },
        ),
        (
            dark,
            ColorAdjustment {
                blacks: 100,
                ..neutral
            },
        ),
        (
            dark,
            ColorAdjustment {
                fade: 100,
                ..neutral
            },
        ),
    ];
    for (source, color) in rises {
        assert!(
            shown(source, color)[0] > shown(source, neutral)[0] + 5,
            "{color:?}"
        );
    }

    let tint = ColorAdjustment {
        tint: 100,
        ..neutral
    };
    let [red, green, _] = shown(middle, tint);
    assert!(red > green + 10, "tint");

    let vibrance = ColorAdjustment {
        vibrance: 100,
        ..neutral
    };
    let spread = |[red, _, blue]: [i32; 3]| red - blue;
    assert!(
        spread(shown(muted, vibrance)) > spread(shown(muted, neutral)) + 5,
        "vibrance"
    );

    let ends = ColorAdjustment {
        shadows: 100,
        highlights: -100,
        ..neutral
    };
    assert_eq!(shown([0; 3], ends), [0; 3]);
    assert_eq!(shown([255; 3], ends), [255; 3]);
}

const SIDE: u32 = 64;

fn full_frame_overlay(green_screen: Option<GreenScreen>) -> Overlay {
    Overlay {
        overlay_id: OverlayId::new(),
        media_id: MediaId::new(),
        start: 0,
        duration: 30,
        source_start: 0,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        volume_percent: 100,
        green_screen,
        placement: None,
        keyframes: Vec::new(),
        fade_in: 0,
        fade_out: 0,
        is_denoised: false,
        is_cut_out: false,
        sticker: None,
    }
}

fn over_red(compositor: &mut Compositor, picture: &VideoFrame, overlay: &Overlay) -> Vec<u8> {
    let red = frame(SIDE, SIDE, |_, _| [191, 0, 0]);
    let mut scene = scene(&red);
    scene.overlays.push(OverlayPicture {
        overlay,
        pose: overlay.pose_at(0),
        frame: picture,
        screen: screen_color(picture),
        mask: None,
    });

    bgra(compositor, &scene, SIDE, SIDE)
}

// A green screen is removed and leaves no rim.
// GIVEN a white square on a green screen, with a column of half white, half green at its side
// WHEN it is drawn over a red clip with the green screen removed at strength 50
// THEN the screen shows the red clip AND the square stays white
// AND the mixed column lets red through and is not green
#[test]
fn a_green_screen_over_a_red_clip_is_gone() {
    let green = [0, 177, 64];
    let subject = frame(SIDE, SIDE, |x, y| match (x, y) {
        (18..20, 20..44) => [128, 216, 160],
        (20..44, 20..44) => [255, 255, 255],
        _ => green,
    });
    let overlay = full_frame_overlay(Some(GreenScreen::new(50)));
    let mut compositor = compositor();

    let bytes = over_red(&mut compositor, &subject, &overlay);

    let [red, green, blue] = rgb_at(&bytes, SIDE, 4, 4);
    assert!(red > 180 && green < 5 && blue < 5, "{red} {green} {blue}");
    let [red, green, blue] = rgb_at(&bytes, SIDE, 31, 31);
    assert!(
        red > 250 && green > 250 && blue > 250,
        "{red} {green} {blue}"
    );
    let [red, green, blue] = rgb_at(&bytes, SIDE, 18, 31);
    assert!((100..230).contains(&green), "{green}");
    assert!(
        green <= red && green.abs_diff(blue) <= 8,
        "{red} {green} {blue}"
    );
}

/// The same signal as 10-bit HLG, the way a phone records HDR.
fn hlg(mut picture: VideoFrame) -> VideoFrame {
    let ten_bit = |plane: &[u8]| plane.iter().flat_map(|value| [0, *value]).collect();
    picture.luma = ten_bit(&picture.luma);
    picture.chroma = ten_bit(&picture.chroma);
    picture.layout = PixelLayout::P010;
    picture.color.matrix = Matrix::Bt2020;
    picture.color.transfer = Transfer::Hlg;
    picture
}

// The golden frame for the edge: hair two pixels wide stays.
// GIVEN dark strands two pixels wide on a green screen
// WHEN they are drawn over a red clip at the default edge
// THEN every strand is still dark AND between them is the red clip
#[test]
fn thin_strands_survive_the_default_edge() {
    let strand = [60, 40, 30];
    let is_strand = |x: u32| x % 12 < 2;
    let subject = frame(SIDE, SIDE, |x, y| match (x, y) {
        (x, 8..56) if is_strand(x) => strand,
        _ => [0, 177, 64],
    });
    let overlay = full_frame_overlay(Some(GreenScreen::new(50)));
    let mut compositor = compositor();

    let bytes = over_red(&mut compositor, &subject, &overlay);

    for x in (12..SIDE - 12).filter(|x| is_strand(*x)) {
        let [red, green, blue] = rgb_at(&bytes, SIDE, x, 32);
        // The second column shares its color sample with the screen, so it is partly clear.
        assert!(
            red < 130 && green < 70 && blue < 60,
            "{x}: {red} {green} {blue}"
        );
        let [red, green, _] = rgb_at(&bytes, SIDE, x + 6, 32);
        assert!(red > 180 && green < 8, "{x}: {red} {green}");
    }
}

// Blue screens and HDR sources are keyed too.
// GIVEN a white square on a blue screen, and the same on a green screen in HLG
// WHEN each is drawn over a red clip
// THEN the screen shows the red clip AND the square stays bright
#[test]
fn a_blue_screen_and_an_hdr_screen_are_removed() {
    let square = |screen: [u8; 3]| {
        frame(SIDE, SIDE, move |x, y| match (x, y) {
            (20..44, 20..44) => [190, 190, 190],
            _ => screen,
        })
    };
    let overlay = full_frame_overlay(Some(GreenScreen::new(50)));
    let mut compositor = compositor();

    for subject in [square([20, 60, 200]), hlg(square([0, 150, 50]))] {
        let bytes = over_red(&mut compositor, &subject, &overlay);

        let [red, green, blue] = rgb_at(&bytes, SIDE, 4, 4);
        assert!(red > 180 && green < 8 && blue < 8, "{red} {green} {blue}");
        let [red, green, blue] = rgb_at(&bytes, SIDE, 31, 31);
        assert!(
            red > 170 && green > 170 && blue > 170,
            "{red} {green} {blue}"
        );
    }
}

// A shadow under a cut-out subject has its shape.
// GIVEN a square on a green screen, keyed, with a shadow, over a red clip
// WHEN it is drawn
// THEN the red is darker right under the square AND not under the empty corners of the picture
#[test]
fn a_keyed_picture_casts_a_shadow_of_its_shape() {
    let side = 640;
    let subject = frame(side, side, |x, y| match (x, y) {
        (200..440, 200..440) => [220, 220, 220],
        _ => [0, 177, 64],
    });
    let mut overlay = full_frame_overlay(Some(GreenScreen::new(50)));
    overlay.scale_percent = 80;
    overlay.placement = Some(Placement {
        has_shadow: true,
        ..Placement::default()
    });
    let red = frame(side, side, |_, _| [191, 0, 0]);
    let mut scene = scene(&red);
    scene.overlays.push(OverlayPicture {
        overlay: &overlay,
        pose: overlay.pose_at(0),
        frame: &subject,
        screen: screen_color(&subject),
        mask: None,
    });
    let mut compositor = compositor();

    let bytes = bgra(&mut compositor, &scene, side, side);

    let under_subject = rgb_at(&bytes, side, 320, 418)[0];
    let under_corner = rgb_at(&bytes, side, 72, 582)[0];
    assert!(under_subject < 170, "{under_subject}");
    assert!(under_corner > 185, "{under_corner}");
}

// The colour picker reads the preview, which shows HDR tone mapped.
// GIVEN an HLG green screen
// WHEN the colour seen on the preview is given by hand
// THEN the screen is removed
#[test]
fn a_color_picked_from_the_preview_keys_an_hdr_screen() {
    let screen = hlg(frame(SIDE, SIDE, |_, _| [40, 170, 60]));
    let mut compositor = compositor();
    let [red, green, blue] = rgb_at(
        &bgra(&mut compositor, &scene(&screen), SIDE, SIDE),
        SIDE,
        32,
        32,
    );
    let picked = u32::from_be_bytes([0, red, green, blue]);
    let overlay = full_frame_overlay(Some(GreenScreen {
        color: Some(picked),
        ..GreenScreen::new(10)
    }));

    let bytes = over_red(&mut compositor, &screen, &overlay);

    let [red, green, blue] = rgb_at(&bytes, SIDE, 32, 32);
    assert!(
        red > 180 && green < 8 && blue < 8,
        "{picked:06x}: {red} {green} {blue}"
    );
}

// A placed clip leaves room for what is behind it.
// GIVEN a red clip at half size, turned by 45 degrees, over a blue background
// WHEN it is drawn
// THEN the middle is red, and a corner of the unturned box and the frame's corner are blue
#[test]
fn a_placed_clip_shows_its_background() {
    let red = frame(SIDE, SIDE, |_, _| [191, 0, 0]);
    let mut scene = scene(&red);
    if let Some(picture) = &mut scene.picture {
        let mut clip = Clip::new(MediaId::new(), 0, 1);
        clip.placement = Some(Placement {
            scale_percent: Some(50),
            rotation_degrees: 45,
            ..Placement::default()
        });
        picture.layout = Some(ClipLayout {
            placement: clip.placement.unwrap_or_default(),
            pose: clip.pose_at(0, FrameRate::THIRTY),
            green_screen: None,
            screen: Default::default(),
            backdrop: Backdrop::Color(0x00_00FF),
            mask: None,
        });
    }
    let mut compositor = compositor();

    let bytes = bgra(&mut compositor, &scene, SIDE, SIDE);

    assert!(rgb_at(&bytes, SIDE, 32, 32)[0] > 180);
    for (x, y) in [(1, 1), (18, 18)] {
        let [r, _, b] = rgb_at(&bytes, SIDE, x, y);
        assert!(r < 10 && b > 240, "{x},{y}: {r} {b}");
    }
}

// Transparent parts of a picture show what is below.
// GIVEN an RGBA picture, clear on the left and half white on the right
// WHEN it is drawn over a red clip
// THEN the left stays red AND the right is half white over red
#[test]
fn transparency_shows_the_clip_below() {
    let mut picture = frame(SIDE, SIDE, |_, _| [0, 0, 0]);
    picture.layout = PixelLayout::Rgba;
    picture.luma = (0..SIDE * SIDE)
        .flat_map(|index| {
            if index % SIDE < SIDE / 2 {
                [0; 4]
            } else {
                [128; 4]
            }
        })
        .collect();
    picture.chroma = Vec::new();
    let overlay = full_frame_overlay(None);
    let mut compositor = compositor();

    let bytes = over_red(&mut compositor, &picture, &overlay);

    let [red, green, _] = rgb_at(&bytes, SIDE, 10, 30);
    assert!(red > 180 && green < 5, "{red} {green}");
    let [red, green, blue] = rgb_at(&bytes, SIDE, 50, 30);
    assert!(red > 220, "{red}");
    assert!(
        green.abs_diff(188) <= 4 && blue.abs_diff(188) <= 4,
        "{green} {blue}"
    );
}

fn with_title(compositor: &mut Compositor, look: TextLook) -> Vec<u8> {
    let (width, height) = (270, 480);
    let source = frame(width, height, |_, _| [180; 3]);
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 1,
        text: "Помол Ўў".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look,
        track: 0,
        animation: Default::default(),
    };
    let mut scene = scene(&source);
    scene.titles.push((&title, TextPose::default()));

    bgra(compositor, &scene, width, height)
}

// A look without values draws the style, and each value changes the picture.
// GIVEN a title in the Large style on a gray picture
// WHEN it is drawn with no look, with the look of the style, and then bold, italic or red
// THEN the first two pictures are equal AND the other three differ from them
#[test]
fn a_look_changes_only_what_it_names() {
    let mut compositor = compositor();
    let plain = with_title(&mut compositor, TextLook::default());
    let changed = [
        TextLook {
            weight: Some(900),
            ..TextLook::default()
        },
        TextLook {
            is_italic: Some(true),
            ..TextLook::default()
        },
        TextLook {
            color: Some(0xFF_0000),
            ..TextLook::default()
        },
    ];

    assert_eq!(
        plain,
        with_title(&mut compositor, TitleStyle::Large.base_look())
    );
    for look in changed {
        let changed = with_title(&mut compositor, look.clone());
        assert_ne!(plain, changed, "{look:?}");
    }
}

// A hostile look draws like the nearest allowed one and breaks nothing.
// GIVEN a title with an unknown font and the largest numbers in every value
// WHEN it is drawn
// THEN the picture equals the one of the clamped look
#[test]
fn a_hostile_look_draws_as_the_clamped_one() {
    let shade = Shade {
        color: u32::MAX,
        strength: u32::MAX,
    };
    let hostile = TextLook {
        font: Some("Wingdings".into()),
        size: Some(u32::MAX),
        weight: Some(u16::MAX),
        color: Some(u32::MAX),
        gradient: Some(u32::MAX),
        outline: Some(Outline {
            color: u32::MAX,
            width: u32::MAX,
        }),
        shadow: Some(shade),
        glow: Some(shade),
        background: Some(Background {
            color: u32::MAX,
            opacity: u32::MAX,
            corner: u32::MAX,
        }),
        letter_spacing: Some(i32::MIN),
        line_spacing: Some(u32::MAX),
        ..TextLook::default()
    };

    let mut compositor = compositor();
    let clamped = with_title(&mut compositor, hostile.clamped());

    assert_eq!(with_title(&mut compositor, hostile), clamped);
}

// GIVEN a title with a one second motion on a gray picture
// WHEN each effect is drawn in the middle of its way in
// THEN the picture differs from the title at rest AND from the picture without the title
#[test]
fn every_text_effect_shows_between_nothing_and_the_title() {
    let (width, height) = (270, 480);
    let source = frame(width, height, |_, _| [180; 3]);
    let mut compositor = compositor();
    let bare = bgra(&mut compositor, &scene(&source), width, height);
    let mut title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 90,
        text: "Латте дома".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: Default::default(),
    };
    let mut draw = |title: &Title, frames_in| {
        let mut scene = scene(&source);
        let rate = FrameRate {
            numerator: 30,
            denominator: 1,
        };
        scene.titles.push((title, title.pose_at(frames_in, rate)));
        bgra(&mut compositor, &scene, width, height)
    };
    let at_rest = draw(&title, 45);

    for kind in [
        TextEffect::Fade,
        TextEffect::Typing,
        TextEffect::Rise,
        TextEffect::Zoom,
        TextEffect::Bounce,
        TextEffect::Blur,
        TextEffect::ByWord,
        TextEffect::FromSide,
    ] {
        title.animation.enter = Some(Motion { kind, duration: 30 });
        let moving = draw(&title, 9);

        assert!(moving != at_rest, "{kind:?} looks settled");
        assert!(moving != bare, "{kind:?} shows nothing");
        assert!(draw(&title, 45) == at_rest, "{kind:?} does not settle");
    }
}

// The caret of the editor stands where these letters are.
// GIVEN a title with spaces in front, shown in capitals
// WHEN its letters are measured
// THEN they count in the stored text AND stand from left to right
#[test]
fn title_letters_point_into_the_stored_text() {
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 1,
        text: "  ab cd".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook {
            is_uppercase: Some(true),
            ..TextLook::default()
        },
        track: 0,
        animation: Default::default(),
    };

    let letters = TitleRuler::default().title_letters(&title, 270, 480);

    let starts: Vec<usize> = letters.iter().map(|letter| letter.bytes.start).collect();
    assert_eq!(starts, [2, 3, 4, 5, 6]);
    assert!(letters.windows(2).all(|pair| pair[0].x < pair[1].x));
}

// GIVEN a gray title with four emoji and a caption with a highlighted word
// WHEN the title is drawn in full and then with only its first three letters
// THEN each emoji keeps its colors and each joined emoji appears as one letter
#[test]
fn emoji_keep_their_colors_and_appear_whole() {
    let (width, height) = (540, 960);
    let source = frame(width, height, |_, _| [180; 3]);
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 1,
        text: "A😀👍🏽👨‍👩‍👧‍👦🇺🇦Б1#*".into(),
        style: TitleStyle::Outline,
        center_x: 500,
        center_y: 500,
        scale_percent: 140,
        look: TextLook {
            gradient: Some(0xdddddd),
            shadow: Some(Shade {
                color: 0,
                strength: 100,
            }),
            letter_spacing: Some(12),
            ..TextLook::default()
        },
        track: 0,
        animation: Default::default(),
    };
    let caption = CaptionLayer {
        text: "Кофе 🇺🇦",
        style: CaptionStyle::CurrentWord,
        look: Default::default(),
        progress_percent: 50,
        words_said: Some(SaidWords {
            count: 1,
            current: Some(0),
            is_last: false,
        }),
        word_percent: 0,
        keys: Vec::new(),
        key_look: Default::default(),
        words_per_line: None,
        center_y: None,
    };
    let mut ruler = TitleRuler::default();
    let letters = ruler.title_letters(&title, width, height);
    let shown: Vec<_> = letters
        .iter()
        .map(|letter| &title.text[letter.bytes.clone()])
        .collect();
    assert_eq!(shown, ["A", "😀", "👍🏽", "👨‍👩‍👧‍👦", "🇺🇦", "Б", "1", "#", "*"]);
    let caption_letters = ruler.caption_letters(&caption, width, height);
    let flag = caption_letters.last().expect("a caption flag");
    let pixels_matching =
        |bytes: &[u8], letter: &editor_render::Letter, matches: fn([u8; 3]) -> bool| {
            let x = letter.x as u32..(letter.x + letter.width) as u32;
            let y = letter.y as u32..(letter.y + letter.height) as u32;
            y.flat_map(|y| x.clone().map(move |x| rgb_at(bytes, width, x, y)))
                .filter(|pixel| matches(*pixel))
                .count()
        };
    let is_colorful =
        |[red, green, blue]: [u8; 3]| red.max(green).max(blue) - red.min(green).min(blue) > 65;
    let is_black = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 45);

    let mut compositor = compositor();
    let mut scene = scene(&source);
    scene.caption = Some(caption);
    scene.titles.push((&title, TextPose::default()));
    let reference = bgra(&mut compositor, &scene, width, height);
    for index in [1, 2, 4] {
        assert!(
            pixels_matching(&reference, &letters[index], is_colorful) > 30,
            "{}",
            shown[index]
        );
    }
    assert!(pixels_matching(&reference, &letters[3], is_black) > 30);
    for letter in &letters[5..] {
        assert_eq!(pixels_matching(&reference, letter, is_colorful), 0);
    }
    assert!(pixels_matching(&reference, flag, is_colorful) > 30);

    scene.titles[0].1.letters_percent = 33;
    let animated = bgra(&mut compositor, &scene, width, height);
    for letter in &letters[1..3] {
        assert!(pixels_matching(&animated, letter, is_colorful) > 30);
    }
    assert_eq!(pixels_matching(&animated, &letters[3], is_black), 0);
    assert_eq!(pixels_matching(&animated, &letters[4], is_colorful), 0);
}

// A word with no frame is never the one being said.
// GIVEN a phrase of three words where only the second has frames, from frame 5 to its end
// WHEN it is shown at its start and at frame 5
// THEN the second word is the current one both times
// AND the trimmed words before it count as said once it sounds, the one after it never does
#[test]
fn a_word_with_no_frame_is_never_the_current_one() {
    let word = |start, duration, text: &str| CaptionWord {
        start,
        duration,
        text: text.into(),
        is_key: false,
    };
    let mut video = Project::new("Кофе").videos.remove(0);
    video.captions.push(Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: 30,
        text: "раз два три".into(),
        look: None,
        style: None,
        words: vec![word(0, 0, "раз"), word(5, 25, "два"), word(30, 0, "три")],
        anchor_music_id: None,
    });
    let said = |frame| caption_layer(&video, frame).and_then(|layer| layer.words_said);
    let expected = |count| SaidWords {
        count,
        current: Some(1),
        is_last: count > 0,
    };

    assert_eq!(said(0), Some(expected(0)));
    assert_eq!(said(5), Some(expected(2)));
}

// A caption style follows the voice, and the export shows what the preview shows.
// GIVEN a phrase of four words without times in the accent, marker, one word, typing and
//   handwriting styles
// WHEN it is rendered at its start and near its end
// THEN the export differs from the preview by less than 2 levels on average
// AND every style but handwriting draws another picture near the end
#[test]
fn new_caption_styles_follow_the_voice_and_export_as_shown() {
    let (width, height) = (540, 960);
    let source = frame(width, height, |x, y| [(x / 3) as u8, (y / 4) as u8, 90]);
    let mut compositor = compositor();

    for style in [
        CaptionStyle::Accent,
        CaptionStyle::Marker,
        CaptionStyle::OneWord,
        CaptionStyle::Typewriter,
        CaptionStyle::Handwriting,
    ] {
        let [start, end] = [0, 90].map(|progress_percent| {
            let mut scene = scene(&source);
            scene.caption = Some(CaptionLayer {
                text: "Молоко вливаем тонкой струйкой",
                style,
                look: Default::default(),
                progress_percent,
                words_said: None,
                word_percent: 0,
                keys: Vec::new(),
                key_look: style.key_look(),
                words_per_line: None,
                center_y: Some(720),
            });
            let preview = bgra(&mut compositor, &scene, width, height);
            let export = planes(&mut compositor, &scene, width, height, Output::Nv12);

            let mut difference = 0.0;
            for y in 0..height {
                for x in 0..width {
                    let chroma = ((y / 2) * width + x / 2 * 2) as usize;
                    let exported = rgb(
                        export.luma[(y * width + x) as usize],
                        export.chroma[chroma],
                        export.chroma[chroma + 1],
                    );
                    let shown = rgb_at(&preview, width, x, y);
                    for (shown, exported) in shown.iter().zip(exported) {
                        difference += f64::from((f32::from(*shown) - exported).abs());
                    }
                }
            }
            let mean = difference / f64::from(width * height * 3);
            assert!(mean < 2.0, "{style:?}: mean difference {mean}");

            preview
        });
        assert_eq!(
            start != end,
            style != CaptionStyle::Handwriting,
            "{style:?}"
        );
    }
}

// Apple Log is shown by Apple's published curve.
// GIVEN a picture at the code Apple gives for an 18 % gray card, marked as Apple Log
// WHEN it is rendered
// THEN it is the gray of 18 % light, and what is read without the compositor agrees
#[test]
fn an_apple_log_gray_card_renders_as_18_percent_gray() {
    // 0.4883 of the full range.
    const CARD: u8 = 125;
    let mut source = frame(64, 64, |_, _| [CARD; 3]);
    source.luma.fill(CARD);
    source.color = ColorInfo {
        matrix: Matrix::Bt2020,
        transfer: Transfer::AppleLog,
        is_full_range: true,
    };
    let mut compositor = compositor();

    let shown = bgra(&mut compositor, &scene(&source), 64, 64);

    // sRGB of 0.18 linear light.
    assert!(shown[0].abs_diff(118) <= 2, "gray {}", shown[0]);
    let read = apple_log_to_srgb([f32::from(CARD) / 255.0; 3]);
    assert!((read[0] * 255.0 - f32::from(shown[0])).abs() <= 2.0);
}

// Every sticker of the set is drawn, and a drawn one comes in line by line.
// GIVEN each kind of sticker that is drawn over ten frames
// WHEN it is drawn at its first, fifth and tenth frame
// THEN it shows nothing, then a part, then the whole drawing
#[test]
fn every_sticker_is_drawn_bit_by_bit() {
    let kinds = [
        StickerKind::ArrowCurved,
        StickerKind::ArrowStraight,
        StickerKind::ArrowWavy,
        StickerKind::ArrowDown,
        StickerKind::Ellipse,
        StickerKind::Underline,
        StickerKind::Marker,
        StickerKind::Burst,
        StickerKind::Square,
        StickerKind::Corners,
        StickerKind::Dashed,
        StickerKind::Circle,
        StickerKind::Check,
        StickerKind::Cross,
        StickerKind::Exclaim,
        StickerKind::Heart,
    ];
    for kind in kinds {
        let sticker = Sticker {
            kind,
            color: kind.color(),
            thickness: 6,
            has_shadow: false,
            appearance: StickerAppearance::Drawn,
            appear_frames: 10,
        };
        let overlay = Overlay::new(MediaId::new(), 0, 30, false);
        let ink = |frames_in| {
            let drawing = sticker_frame(&overlay, sticker, frames_in, (540, 960)).unwrap();
            drawing
                .luma
                .chunks(4)
                .filter(|pixel| pixel[3] > 128)
                .count()
        };

        assert_eq!(ink(0), 0, "{kind:?}");
        assert!(0 < ink(5) && ink(5) < ink(10), "{kind:?}");
    }
}
