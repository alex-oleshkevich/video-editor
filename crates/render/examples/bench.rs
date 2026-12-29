use std::time::{Duration, Instant};

use anyhow::Result;
use editor_core::{
    CaptionStyle, Clip, ColorAdjustment, ColorInfo, Effect, EffectKind, FrameRate, GreenScreen,
    Matrix, MediaId, Overlay, OverlayId, PixelLayout, Placement, Rotation, Transfer,
    TransitionKind, VideoFrame,
};
use editor_render::{
    Backdrop, CaptionLayer, ClipLayout, Compositor, FrameScene, Incoming, Output, OverlayPicture,
    Picture, screen_color,
};

const SAMPLES: usize = 60;
const WARM_UP: usize = 5;

fn frame(width: u32, height: u32) -> VideoFrame {
    let pixels = (width * height) as usize;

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
        luma: (0..pixels)
            .map(|index| (16 + index * 7 % 220) as u8)
            .collect(),
        chroma: (0..pixels / 2)
            .map(|index| (64 + index * 5 % 128) as u8)
            .collect(),
    }
}

/// The time this thread has spent on a CPU, which a busy computer does not stretch.
fn cpu_time() -> Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let nanos = text
        .split_whitespace()
        .next()
        .and_then(|part| part.parse().ok());

    Duration::from_nanos(nanos.unwrap_or(0))
}

/// `sample` returns the time of its frame on the GPU, where the GPU tells it.
fn percentiles(
    name: &str,
    mut sample: impl FnMut(usize) -> Result<Option<Duration>>,
) -> Result<()> {
    let mut times: [Vec<Duration>; 3] = Default::default();
    for index in 0..WARM_UP + SAMPLES {
        let (start, cpu_start) = (Instant::now(), cpu_time());
        let gpu = sample(index)?;
        if index >= WARM_UP {
            times[0].push(start.elapsed());
            times[1].push(cpu_time().saturating_sub(cpu_start));
            times[2].extend(gpu);
        }
    }

    let summary: Vec<String> = ["wall", "cpu", "gpu"]
        .into_iter()
        .zip(&mut times)
        .filter(|(_, times)| !times.is_empty())
        .map(|(what, times)| {
            times.sort();
            let millis = |part: usize| times[times.len() * part / 100].as_secs_f64() * 1000.0;
            format!("{what} p50 {:.2} p95 {:.2}", millis(50), millis(95))
        })
        .collect();
    println!("{name}: {} ms", summary.join(", "));

    Ok(())
}

/// A subject in the middle third of a green screen.
fn screen_frame(width: u32, height: u32) -> VideoFrame {
    let is_subject = |x: u32, y: u32| (width / 3..width * 2 / 3).contains(&x) && y > height / 3;
    let mut picture = frame(width, height);
    picture.luma = (0..height)
        .flat_map(|y| (0..width).map(move |x| if is_subject(x, y) { 180 } else { 124 }))
        .collect();
    picture.chroma = (0..height / 2)
        .flat_map(|y| (0..width / 2).map(move |x| (x * 2, y * 2)))
        .flat_map(|(x, y)| {
            if is_subject(x, y) {
                [128, 128]
            } else {
                [99, 66]
            }
        })
        .collect();
    picture
}

/// The costly ways to draw a clip and an overlay, against a plain clip.
fn layers(compositor: &mut Compositor, clip: &VideoFrame) -> Result<()> {
    let keyed = screen_frame(clip.width, clip.height);
    let screen = screen_color(&keyed);
    let half = Placement {
        scale_percent: Some(50),
        ..Placement::default()
    };
    let overlay = |green_screen, has_shadow| Overlay {
        overlay_id: OverlayId::new(),
        media_id: MediaId::new(),
        start: 0,
        duration: 1,
        source_start: 0,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        volume_percent: 100,
        green_screen,
        is_denoised: false,
        is_cut_out: false,
        sticker: None,
        placement: Some(Placement {
            has_shadow,
            ..Placement::default()
        }),
        keyframes: Vec::new(),
        fade_in: 0,
        fade_out: 0,
    };
    let shrunk = GreenScreen {
        shrink: Some(50),
        ..GreenScreen::new(50)
    };

    for (name, layout, over) in [
        ("plain clip", None, None),
        ("half clip on black", Some(Backdrop::Black), None),
        ("half clip on blur", Some(Backdrop::Blur), None),
        (
            "keyed overlay",
            None,
            Some(overlay(Some(GreenScreen::new(50)), false)),
        ),
        (
            "keyed overlay, shrink",
            None,
            Some(overlay(Some(shrunk), false)),
        ),
        (
            "keyed overlay, shaped shadow",
            None,
            Some(overlay(Some(GreenScreen::new(50)), true)),
        ),
        ("overlay, box shadow", None, Some(overlay(None, true))),
    ] {
        let layout = &layout;
        percentiles(&format!("Bgra8 1080x1920, {name}"), |_| {
            let scene = FrameScene {
                effect_layers: Vec::new(),
                progress_bar: None,
                picture: Some(Picture {
                    frame: clip,
                    color: ColorAdjustment::default(),
                    filter: None,
                    effect: None,
                    layout: layout.as_ref().map(|backdrop| ClipLayout {
                        placement: half,
                        pose: {
                            let mut clip = Clip::new(MediaId::new(), 0, 1);
                            clip.placement = Some(half);
                            clip.pose_at(0, FrameRate::THIRTY)
                        },
                        green_screen: None,
                        screen,
                        backdrop: match backdrop {
                            Backdrop::Blur => Backdrop::Blur,
                            _ => Backdrop::Black,
                        },
                        mask: None,
                    }),
                }),
                incoming: None,
                seconds: 0.0,
                overlays: over
                    .iter()
                    .map(|overlay| OverlayPicture {
                        overlay,
                        pose: overlay.pose_at(0),
                        frame: &keyed,
                        screen,
                        mask: None,
                    })
                    .collect(),
                caption: None,
                titles: Vec::new(),
            };
            compositor.render(&scene, 1080, 1920, Output::Bgra8)?;
            Ok(compositor.gpu_time())
        })?;
    }

    Ok(())
}

/// What each transition costs an export, half way through, where it does the most.
fn transitions(compositor: &mut Compositor, clip: &VideoFrame) -> Result<()> {
    let next = screen_frame(clip.width, clip.height);
    let picture = |frame| Picture {
        frame,
        color: ColorAdjustment::default(),
        filter: None,
        effect: None,
        layout: None,
    };

    for kind in TransitionKind::ALL {
        percentiles(&format!("Nv12 1080x1920, {kind:?}"), |_| {
            let scene = FrameScene {
                effect_layers: Vec::new(),
                progress_bar: None,
                picture: Some(picture(clip)),
                incoming: Some(Incoming {
                    picture: picture(&next),
                    kind,
                    progress: 0.5,
                }),
                seconds: 0.0,
                overlays: Vec::new(),
                caption: None,
                titles: Vec::new(),
            };
            compositor.render(&scene, 1080, 1920, Output::Nv12)?;
            Ok(compositor.gpu_time())
        })?;
    }

    Ok(())
}

/// What each effect and a fully adjusted color cost an export.
fn looks(compositor: &mut Compositor, clip: &VideoFrame) -> Result<()> {
    let color = ColorAdjustment {
        brightness: 20,
        contrast: 20,
        saturation: 20,
        temperature: 20,
        exposure: 20,
        highlights: 20,
        shadows: 20,
        whites: 20,
        blacks: 20,
        tint: 20,
        vibrance: 20,
        fade: 20,
    };
    let mut cases = vec![("color".to_owned(), color, None)];
    cases.extend(EffectKind::ALL.map(|kind| {
        let effect = Effect {
            kind,
            strength_percent: 100,
        };
        (
            format!("{kind:?}"),
            ColorAdjustment::default(),
            Some(effect),
        )
    }));

    for (name, color, effect) in cases {
        percentiles(&format!("Nv12 1080x1920, {name}"), |_| {
            let scene = FrameScene {
                effect_layers: Vec::new(),
                progress_bar: None,
                picture: Some(Picture {
                    frame: clip,
                    color,
                    filter: None,
                    effect,
                    layout: None,
                }),
                incoming: None,
                seconds: 0.3,
                overlays: Vec::new(),
                caption: None,
                titles: Vec::new(),
            };
            compositor.render(&scene, 1080, 1920, Output::Nv12)?;
            Ok(compositor.gpu_time())
        })?;
    }

    Ok(())
}

fn main() -> Result<()> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    println!("adapter: {}", adapter.get_info().name);

    let full_hd = frame(1080, 1920);
    let ultra_hd = frame(3840, 2160);
    let mut compositor = Compositor::new()?;
    compositor.start_timing();
    layers(&mut compositor, &full_hd)?;
    transitions(&mut compositor, &full_hd)?;
    looks(&mut compositor, &full_hd)?;
    let mut run =
        |frame: &VideoFrame, text: &str, style, progress_percent, width, height, output| {
            let scene = FrameScene {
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
                caption: Some(CaptionLayer {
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
                }),
                titles: Vec::new(),
            };
            compositor.render(&scene, width, height, output)?;
            Ok(compositor.gpu_time())
        };
    let text = "Молоко вливаем тонкой струйкой";
    let plain = CaptionStyle::Plain;

    percentiles("Bgra8 648x1152", |_| {
        run(&full_hd, text, plain, 0, 648, 1152, Output::Bgra8)
    })?;
    percentiles("Nv12 1080x1920", |_| {
        run(&full_hd, text, plain, 0, 1080, 1920, Output::Nv12)
    })?;
    percentiles("P010Hlg 1080x1920", |_| {
        run(&full_hd, text, plain, 0, 1080, 1920, Output::P010Hlg)
    })?;

    let mut rotated = ultra_hd;
    rotated.rotation = Rotation::Clockwise90;
    percentiles("Bgra8 648x1152 from a rotated 4K source", |_| {
        run(&rotated, text, plain, 0, 648, 1152, Output::Bgra8)
    })?;
    percentiles("Bgra8 648x1152, a new caption every frame", |index| {
        let text = format!("{text} {index}");
        run(&full_hd, &text, plain, 0, 648, 1152, Output::Bgra8)
    })?;
    percentiles("Nv12 1080x1920, a new caption every frame", |index| {
        let text = format!("{text} {index}");
        run(&full_hd, &text, plain, 0, 1080, 1920, Output::Nv12)
    })?;

    Ok(())
}
