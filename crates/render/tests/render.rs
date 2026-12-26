use editor_core::{
    Background, CaptionStyle, Clip, ColorAdjustment, ColorInfo, Effect, EffectKind, FrameRate,
    GreenScreen, Matrix, MediaId, Motion, Outline, Overlay, OverlayId, PixelLayout, Placement,
    Rotation, Shade, TextEffect, TextLook, TextPose, Title, TitleId, TitleStyle, Transfer,
    TransitionKind, VideoFrame,
};
use editor_render::{
    Backdrop, CaptionLayer, ClipLayout, Compositor, FrameScene, Incoming, Output, OverlayPicture,
    Picture, RenderedFrame, TitleRuler, screen_color,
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
    let mut compositor = Compositor::new().expect("a GPU");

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
        words_per_line: None,
    });
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");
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
    let mut compositor = Compositor::new().expect("a GPU");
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
    let mut compositor = Compositor::new().expect("a GPU");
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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    });
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");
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
        });
    }
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().expect("a GPU");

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
    let mut compositor = Compositor::new().unwrap();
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

    let mut compositor = Compositor::new().unwrap();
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
    let mut compositor = Compositor::new().unwrap();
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
