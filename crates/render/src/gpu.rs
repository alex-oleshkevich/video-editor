use std::sync::mpsc;
use std::sync::{Arc, LazyLock, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    CaptionStyle, ColorInfo, Effect, EffectKind, Mask, Matrix, PixelLayout, Rotation, TextLook,
    TextPose, TitleStyle, Transfer, TransitionKind, VideoFrame,
};
use pollster::block_on;

use crate::layer::{self, Drawing, LayerParams};
use crate::look::{self, Look, LookParams};
use crate::picture::{self, Grade, Mapping, PictureParams};
use crate::raster::Raster;
use crate::recent::Recent;
use crate::{
    Backdrop, ClipLayout, FrameScene, Output, OverlayPicture, Picture, RenderedFrame, clip_spot,
    overlay_spot,
};

pub(crate) const MAX_SIDE: u32 = 8192;
pub(crate) const MAX_TEXTS: usize = 33;
const MAX_GRAPHICS: usize = MAX_TEXTS + 1;
/// Overlays on the screen at once; the ones below the top ones are left out.
pub const MAX_SHOWN_OVERLAYS: usize = 6;
/// The clip on the screen and the one a transition brings, and the image behind each.
const CLIP_SOURCES: usize = 4;
const BACKDROP_SOURCE: usize = 2;
const CLIP_LAYERS: usize = 2;
const CACHED_TEXTS: usize = 48;
const CACHED_TARGETS: usize = 3;
/// Two clips with a blurred backdrop of three draws and an effect of two, and a transition of two.
const LAYER_LOOK: usize = 14;
const MAX_LOOKS: usize = LAYER_LOOK + 2 * editor_core::MAX_ACTIVE_EFFECT_LAYERS;
/// The uniform and the input of `fs_grade` in `picture.wgsl`.
const GRADE_BINDINGS: [u32; 2] = [3, 6];
const SCRATCH_PICTURES: usize = 4;
/// A blurred backdrop has no detail to lose, so it is made at a part of the size.
const BACKDROP_PART: u32 = 4;
const AREA_BYTES: u64 = 16;
const ENCODING_BYTES: u64 = 32;
const BACKDROP_BLUR: Effect = Effect {
    kind: EffectKind::Blur,
    strength_percent: 100,
};
const READBACK_TIMEOUT: Duration = Duration::from_secs(5);
// Without a graphics card the processors draw and compile the shaders, and on a busy computer a
// sound frame takes far longer than a card would before it counts as hung.
const SOFTWARE_READBACK_TIMEOUT: Duration = Duration::from_secs(60);
const WORKING_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[derive(Clone, PartialEq)]
pub(crate) struct TextKey {
    pub text: String,
    pub look: TextLook,
    pub kind: TextKind,
    pub zoom_bits: u32,
    pub height_bits: u32,
    /// The words of a caption that are set apart.
    pub marks: Vec<usize>,
    pub key_look: TextLook,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TextKind {
    Solid(u32),
    Caption {
        style: CaptionStyle,
        page: usize,
        said_bytes: usize,
    },
    Title {
        style: TitleStyle,
        scale_percent: u32,
        pose: TextPose,
    },
}

/// A text image on the GPU and the size of the text box inside it, in pixels.
#[derive(Clone)]
pub(crate) struct TextImage {
    bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    padding: u32,
    pub box_width: f32,
    pub box_height: f32,
}

/// An overlay with the top left corner of its text box.
pub(crate) struct Placed {
    pub image: TextImage,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone)]
struct Source {
    size: (u32, u32, PixelLayout),
    /// The side of the mask of a cut-out; 1 without one.
    mask_side: u32,
    mask: wgpu::Texture,
    luma: wgpu::Texture,
    chroma: wgpu::Texture,
    /// Each pipeline has its own, so that one source can be drawn by both in a frame.
    picture_params: wgpu::Buffer,
    layer_params: wgpu::Buffer,
    layer: wgpu::Buffer,
    picture_bind: wgpu::BindGroup,
    /// Made when the source is first drawn as a layer.
    layer_bind: Arc<OnceLock<wgpu::BindGroup>>,
}

#[derive(Clone)]
struct Plane {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    texture: wgpu::Texture,
    offset: u64,
    row_bytes: u32,
    padded_row_bytes: u32,
}

#[derive(Clone)]
struct Targets {
    working: wgpu::TextureView,
    /// Made when the first effect or transition needs them.
    scratch: Arc<OnceLock<[wgpu::TextureView; SCRATCH_PICTURES]>>,
    small: Arc<OnceLock<[wgpu::TextureView; 3]>>,
    planes: Vec<Plane>,
    readback: wgpu::Buffer,
}

/// One draw. The last one of a frame goes to the working picture, under the text.
struct Step {
    /// `None` keeps what the target has.
    clear: Option<wgpu::Color>,
    draw: Option<Draw>,
    target: wgpu::TextureView,
}

struct Draw {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    /// The area of a layer; `None` draws the whole target.
    area: Option<u32>,
}

/// Built at its first use: a driver that has not seen a shader takes seconds for it.
type Pipeline = LazyLock<wgpu::RenderPipeline, Box<dyn FnOnce() -> wgpu::RenderPipeline + Send>>;

struct Pipelines {
    look: Pipeline,
    picture: Pipeline,
    overlay: Pipeline,
    layer: Pipeline,
    grade: Pipeline,
    bgra: Pipeline,
    nv12: [Pipeline; 2],
    p010: [Pipeline; 2],
}

pub(crate) struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The first error of the device, which then is not used again.
    failure: Arc<OnceLock<String>>,
    can_read_ten_bit: bool,
    readback_timeout: Duration,
    pipelines: Arc<Pipelines>,
    sampler: wgpu::Sampler,
    looks: [wgpu::Buffer; MAX_LOOKS],
    grades: [wgpu::Buffer; editor_core::MAX_ACTIVE_EFFECT_LAYERS],
    encoding: wgpu::Buffer,
    areas: wgpu::Buffer,
    sources: [Option<Source>; CLIP_SOURCES + MAX_SHOWN_OVERLAYS],
    targets: Recent<(u32, u32, Output), Targets>,
    texts: Recent<TextKey, TextImage>,
    /// Only a benchmark asks for it.
    pub timer: Option<Timer>,
}

/// Times a frame on the GPU itself, from its first pass to the copy for the CPU.
pub(crate) struct Timer {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    readback: wgpu::Buffer,
    pub last: Option<Duration>,
}

impl Gpu {
    /// Builds all that the preview draws with on other threads. A frame waits only for the ones it
    /// needs, and playback does not stop at the first effect.
    pub(crate) fn build_ahead(&self) {
        let needed: [fn(&Pipelines) -> &Pipeline; 6] = [
            |pipelines| &pipelines.picture,
            |pipelines| &pipelines.bgra,
            |pipelines| &pipelines.layer,
            |pipelines| &pipelines.look,
            |pipelines| &pipelines.overlay,
            |pipelines| &pipelines.grade,
        ];
        for pipeline in needed {
            let pipelines = self.pipelines.clone();
            // Without a thread it is built at its first use.
            let _ = thread::Builder::new().name("shader".into()).spawn(move || {
                LazyLock::force(pipeline(&pipelines));
            });
        }
    }

    pub(crate) fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no graphics adapter")?;
        let ten_bit = adapter.features() & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
        let timing = adapter.features()
            & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("compositor"),
            required_features: ten_bit | timing,
            ..Default::default()
        }))
        .context("the graphics adapter refused a device")?;

        // Without a handler wgpu panics on an error.
        let failure = Arc::new(OnceLock::new());
        let first = failure.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            tracing::error!(%error, "gpu error");
            let _ = first.set(error.to_string());
        }));
        let first = failure.clone();
        device.set_device_lost_callback(move |reason, _| {
            tracing::warn!(?reason, "gpu device lost");
            let _ = first.set(format!("the device was lost: {reason:?}"));
        });

        let pipelines = Arc::new(Pipelines::new(&device));
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let looks = std::array::from_fn(|_| {
            buffer(size_of::<LookParams>() as u64, wgpu::BufferUsages::UNIFORM)
        });
        let grades = std::array::from_fn(|_| {
            buffer(
                size_of::<PictureParams>() as u64,
                wgpu::BufferUsages::UNIFORM,
            )
        });
        let encoding = buffer(ENCODING_BYTES, wgpu::BufferUsages::UNIFORM);
        let areas = buffer(
            AREA_BYTES * (MAX_GRAPHICS + MAX_SHOWN_OVERLAYS + CLIP_LAYERS) as u64,
            wgpu::BufferUsages::VERTEX,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Ok(Self {
            device,
            queue,
            failure,
            can_read_ten_bit: !ten_bit.is_empty(),
            readback_timeout: if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
                SOFTWARE_READBACK_TIMEOUT
            } else {
                READBACK_TIMEOUT
            },
            pipelines,
            sampler,
            looks,
            grades,
            encoding,
            areas,
            sources: std::array::from_fn(|_| None),
            targets: Recent::new(CACHED_TARGETS),
            texts: Recent::new(CACHED_TEXTS),
            timer: None,
        })
    }

    /// Does nothing on a GPU that cannot time itself.
    pub(crate) fn start_timing(&mut self) {
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        {
            return;
        }

        let buffer = |usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timer"),
                size: 2 * size_of::<u64>() as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        self.timer = Some(Timer {
            queries: self.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("timer"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            readback: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            last: None,
        });
    }

    fn read_timer(&mut self, submission: Option<wgpu::SubmissionIndex>) -> Result<()> {
        let Some(timer) = &mut self.timer else {
            return Ok(());
        };

        timer.readback.map_async(wgpu::MapMode::Read, .., |_| {});
        self.device.poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(self.readback_timeout),
        })?;
        let ticks: [u64; 2] = *bytemuck::from_bytes(&timer.readback.get_mapped_range(..)?);
        timer.readback.unmap();
        let nanos =
            ticks[1].saturating_sub(ticks[0]) as f64 * f64::from(self.queue.get_timestamp_period());
        timer.last = Some(Duration::from_nanos(nanos as u64));

        Ok(())
    }

    /// The text image for `key`; `paint` runs only when it is not on the GPU yet.
    pub(crate) fn text(
        &mut self,
        key: TextKey,
        paint: impl FnOnce() -> (Raster, f32, f32),
    ) -> TextImage {
        let (device, queue, pipeline) = (&self.device, &self.queue, &self.pipelines.overlay);
        let make = || {
            let (raster, box_width, box_height) = paint();
            let texture = texture(
                device,
                raster.width,
                raster.height,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            );
            write(queue, &texture, &raster.rgba, raster.width * 4);
            let bind_group = bind(device, pipeline, &[view_resource(&view(&texture))]);

            TextImage {
                bind_group,
                width: raster.width,
                height: raster.height,
                padding: raster.padding,
                box_width,
                box_height,
            }
        };

        self.texts.get_or_insert_with(key, make).clone()
    }

    pub(crate) fn draw(
        &mut self,
        scene: &FrameScene,
        overlays: &[Placed],
        width: u32,
        height: u32,
        output: Output,
    ) -> Result<RenderedFrame> {
        let targets = self.targets(width, height, output);
        let steps = self.steps(scene, &targets, width, height, output)?;
        let effect_steps = (!scene.effect_layers.is_empty()).then(|| {
            let [first_target, second_target, spare, _] = self.scratch(&targets, width, height);
            let mut frame = StepWriter {
                targets: &targets,
                size: (width, height),
                seconds: scene.seconds,
                is_hdr: output == Output::P010Hlg,
                steps: Vec::new(),
                looks: LAYER_LOOK,
            };
            let mut input = &targets.working;
            // Each draw reads what the one before it wrote, so the two take turns.
            let mut results = [first_target, second_target];
            for (index, layer) in scene.effect_layers.iter().enumerate() {
                if layer.has_grade() {
                    let grade = Grade {
                        color: layer.color,
                        filter: layer.filter,
                    };
                    self.add_grade(&mut frame, index, grade, input, results[0]);
                    input = results[0];
                    results.swap(0, 1);
                }
                let Some((first, second)) = layer.effect.map(look::effect) else {
                    continue;
                };
                let result = results[0];
                if let Some(second) = second {
                    self.add_look(&mut frame, (width, height), first, [input, input], spare);
                    self.add_look(&mut frame, (width, height), second, [input, spare], result);
                } else {
                    self.add_look(&mut frame, (width, height), first, [input, input], result);
                }
                input = result;
                results.swap(0, 1);
            }
            (frame.steps, input)
        });
        let is_hdr = output == Output::P010Hlg;
        let layers = self.layers(&scene.overlays, width, height, is_hdr)?;
        self.write_areas(overlays, width, height);
        self.write_encoding(output);

        let mut encoder = self.device.create_command_encoder(&Default::default());
        let (last, first_steps) = match steps.split_last() {
            Some((last, others)) => (Some(last), others),
            None => (None, steps.as_slice()),
        };
        if let Some(timer) = &self.timer {
            encoder.write_timestamp(&timer.queries, 0);
        }
        for step in first_steps {
            let mut pass = begin_pass(&mut encoder, &step.target, step.clear);
            step.draw(&mut pass, &self.areas);
        }
        {
            let clear = last.map_or(Some(wgpu::Color::BLACK), |last| last.clear);
            let mut pass = begin_pass(&mut encoder, &targets.working, clear);
            if let Some(last) = last {
                last.draw(&mut pass, &self.areas);
            }
            pass.set_vertex_buffer(0, self.areas.slice(..));
            // Naming the pipeline builds it, so a frame without layers must not.
            if !layers.is_empty() {
                pass.set_pipeline(&self.pipelines.layer);
            }
            for (index, layer) in (MAX_GRAPHICS as u32..).zip(&layers) {
                pass.set_bind_group(0, layer, &[]);
                pass.draw(0..4, index..index + 1);
            }
            if effect_steps.is_none() {
                self.draw_text(&mut pass, overlays);
            }
        }
        if let Some((steps, result)) = &effect_steps {
            for step in steps {
                let mut pass = begin_pass(&mut encoder, &step.target, step.clear);
                step.draw(&mut pass, &self.areas);
            }
            let mut pass = begin_pass(&mut encoder, result, None);
            pass.set_vertex_buffer(0, self.areas.slice(..));
            self.draw_text(&mut pass, overlays);
        }
        for plane in &targets.planes {
            let black = Some(wgpu::Color::BLACK);
            let mut pass = begin_pass(&mut encoder, &view(&plane.texture), black);
            pass.set_pipeline(&plane.pipeline);
            let effected = effect_steps.as_ref().map(|(_, result)| {
                bind(
                    &self.device,
                    &plane.pipeline,
                    &[view_resource(result), self.encoding.as_entire_binding()],
                )
            });
            pass.set_bind_group(0, effected.as_ref().unwrap_or(&plane.bind_group), &[]);
            pass.draw(0..3, 0..1);
        }
        for plane in &targets.planes {
            encoder.copy_texture_to_buffer(
                plane.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &targets.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: plane.offset,
                        bytes_per_row: Some(plane.padded_row_bytes),
                        rows_per_image: None,
                    },
                },
                plane.texture.size(),
            );
        }
        if let Some(timer) = &self.timer {
            encoder.write_timestamp(&timer.queries, 1);
            encoder.resolve_query_set(&timer.queries, 0..2, &timer.resolved, 0);
            encoder.copy_buffer_to_buffer(&timer.resolved, 0, &timer.readback, 0, None);
        }
        let submission = self.queue.submit([encoder.finish()]);
        let mut planes = self.read(&targets, submission.clone())?.into_iter();
        self.read_timer(submission)?;

        let first = planes.next().context("no output plane")?;
        if output == Output::Bgra8 {
            return Ok(RenderedFrame::Bgra {
                width,
                height,
                bytes: first,
            });
        }

        let is_hdr = output == Output::P010Hlg;
        Ok(RenderedFrame::Yuv(VideoFrame {
            width,
            height,
            layout: if is_hdr {
                PixelLayout::P010
            } else {
                PixelLayout::Nv12
            },
            color: ColorInfo {
                matrix: if is_hdr {
                    Matrix::Bt2020
                } else {
                    Matrix::Bt709
                },
                transfer: if is_hdr { Transfer::Hlg } else { Transfer::Sdr },
                is_full_range: false,
            },
            rotation: Rotation::None,
            ticks: scene
                .picture
                .as_ref()
                .map_or(0, |picture| picture.frame.ticks),
            luma: first,
            chroma: planes.next().context("no chroma plane")?,
        }))
    }

    fn draw_text(&self, pass: &mut wgpu::RenderPass, overlays: &[Placed]) {
        pass.set_pipeline(&self.pipelines.overlay);
        for (index, placed) in (0..).zip(overlays) {
            pass.set_bind_group(0, &placed.image.bind_group, &[]);
            pass.draw(0..4, index..index + 1);
        }
    }

    fn steps(
        &mut self,
        scene: &FrameScene,
        targets: &Targets,
        width: u32,
        height: u32,
        output: Output,
    ) -> Result<Vec<Step>> {
        let Some(picture) = &scene.picture else {
            return Ok(Vec::new());
        };

        let is_hdr = output == Output::P010Hlg;
        let mut frame = StepWriter {
            targets,
            size: (width, height),
            seconds: scene.seconds,
            is_hdr,
            steps: Vec::new(),
            looks: 0,
        };
        let Some(incoming) = &scene.incoming else {
            self.add_picture(&mut frame, 0, picture, &targets.working)?;
            return Ok(frame.steps);
        };

        let [leaving, arriving, spare, ..] = self.scratch(targets, width, height);
        self.add_picture(&mut frame, 0, picture, leaving)?;
        self.add_picture(&mut frame, 1, &incoming.picture, arriving)?;
        let mixed = look::transition(incoming.kind, incoming.progress);
        let size = (width, height);
        if incoming.kind == TransitionKind::Blur {
            let (small, [shrunk, across, blurred]) = self.small(targets, size);
            let ([shrink, first, second, soften], is_weak) =
                look::soft_transition(incoming.progress);
            self.add_look(&mut frame, small, shrink, [leaving, arriving], &shrunk);
            self.add_look(&mut frame, small, first, [&shrunk, &shrunk], &across);
            self.add_look(&mut frame, small, second, [&shrunk, &across], &blurred);
            let sharp = if is_weak {
                self.add_look(&mut frame, size, mixed, [leaving, arriving], spare);
                spare
            } else {
                &blurred
            };
            self.add_look(
                &mut frame,
                size,
                soften,
                [sharp, &blurred],
                &targets.working,
            );
        } else if let Some(fill) = look::smear_fill(incoming.kind, incoming.progress) {
            self.add_look(&mut frame, size, mixed, [leaving, arriving], spare);
            self.add_look(&mut frame, size, fill, [spare, spare], &targets.working);
        } else {
            self.add_look(
                &mut frame,
                size,
                mixed,
                [leaving, arriving],
                &targets.working,
            );
        }

        Ok(frame.steps)
    }

    /// Uploads the overlays and returns what to draw them with.
    fn layers(
        &mut self,
        overlays: &[OverlayPicture],
        width: u32,
        height: u32,
        is_hdr: bool,
    ) -> Result<Vec<wgpu::BindGroup>> {
        let shown = overlays.len().saturating_sub(MAX_SHOWN_OVERLAYS);

        overlays[shown..]
            .iter()
            .enumerate()
            .map(|(index, picture)| {
                let overlay = picture.overlay;
                let frame = picture.frame;
                let spot = overlay_spot(&picture.pose, picture::upright_size(frame), width, height);
                let mut placement = overlay.placement.unwrap_or_default();
                if let Some(sticker) = overlay.sticker {
                    placement.has_shadow = sticker.has_shadow;
                }
                let mut drawing = layer::drawing(
                    spot,
                    &placement,
                    &picture.pose,
                    overlay.green_screen,
                    picture.screen,
                    frame,
                    (width, height),
                );
                if picture.mask.is_some() {
                    drawing.params.cut_out();
                }
                let source = self.readable(CLIP_SOURCES + index, frame, picture.mask)?;
                self.write_layer(&source, frame, Grade::default(), &drawing, is_hdr);
                self.write_area(MAX_GRAPHICS + index, drawing.corners, width, height);

                Ok(self.layer_bind(&source))
            })
            .collect()
    }

    fn write_layer(
        &self,
        source: &Source,
        frame: &VideoFrame,
        grade: Grade,
        drawing: &Drawing,
        is_hdr: bool,
    ) {
        let params = picture::params(frame, grade, drawing.mapping, is_hdr);
        self.queue
            .write_buffer(&source.layer_params, 0, bytemuck::bytes_of(&params));
        self.queue
            .write_buffer(&source.layer, 0, bytemuck::bytes_of(&drawing.params));
    }

    fn readable(&mut self, slot: usize, frame: &VideoFrame, mask: Option<&Mask>) -> Result<Source> {
        ensure!(
            mask.is_none_or(|mask| {
                (1..=MAX_SIDE).contains(&mask.side)
                    && mask.values.len() == mask.side as usize * mask.side as usize
            }),
            "the mask of a cut-out is damaged"
        );
        ensure!(
            frame.layout != PixelLayout::P010 || self.can_read_ten_bit,
            "this GPU cannot read 10-bit video"
        );

        Ok(self.upload(slot, frame, mask))
    }

    /// The draw that fills the target with the middle of a picture.
    fn cover(
        &mut self,
        (width, height): (u32, u32),
        is_hdr: bool,
        source: &Source,
        picture: &VideoFrame,
        grade: Grade,
        target: &wgpu::TextureView,
    ) -> Step {
        let mapping = Mapping::cover(picture, width, height);
        let params = picture::params(picture, grade, mapping, is_hdr);
        self.queue
            .write_buffer(&source.picture_params, 0, bytemuck::bytes_of(&params));

        Step {
            clear: Some(wgpu::Color::BLACK),
            draw: Some(Draw {
                pipeline: self.pipelines.picture.clone(),
                bind_group: source.picture_bind.clone(),
                area: None,
            }),
            target: target.clone(),
        }
    }

    /// Draws one clip with its color, place and effect.
    fn add_picture(
        &mut self,
        frame: &mut StepWriter,
        slot: usize,
        picture: &Picture,
        target: &wgpu::TextureView,
    ) -> Result<()> {
        let (width, height) = frame.size;
        let mask = picture.layout.as_ref().and_then(|layout| layout.mask);
        let source = self.readable(slot, picture.frame, mask)?;
        let effect = picture.effect.map(look::effect);
        let plain = match effect {
            Some(_) => self.scratch(frame.targets, width, height)[2].clone(),
            None => target.clone(),
        };
        match &picture.layout {
            Some(layout) => self.add_placed(frame, slot, picture, layout, &source, &plain)?,
            None => {
                let step = self.cover(
                    frame.size,
                    frame.is_hdr,
                    &source,
                    picture.frame,
                    Grade {
                        color: picture.color,
                        filter: picture.filter,
                    },
                    &plain,
                );
                frame.steps.push(step);
            }
        }

        let Some((first, second)) = effect else {
            return Ok(());
        };

        let spare = self.scratch(frame.targets, width, height)[3].clone();
        if let Some(second) = second {
            self.add_look(frame, frame.size, first, [&plain, &plain], &spare);
            self.add_look(frame, frame.size, second, [&plain, &spare], target);
        } else {
            self.add_look(frame, frame.size, first, [&plain, &plain], target);
        }

        Ok(())
    }

    /// Draws what is behind the clip, and the clip on top in its place.
    fn add_placed(
        &mut self,
        frame: &mut StepWriter,
        slot: usize,
        picture: &Picture,
        layout: &ClipLayout,
        source: &Source,
        target: &wgpu::TextureView,
    ) -> Result<()> {
        let (width, height) = frame.size;
        let clear = |color: wgpu::Color| Step {
            clear: Some(color),
            draw: None,
            target: target.clone(),
        };
        match layout.backdrop {
            Backdrop::Black => frame.steps.push(clear(wgpu::Color::BLACK)),
            Backdrop::Color(color) => {
                let [r, g, b] = layer::working(color).map(f64::from);
                frame.steps.push(clear(wgpu::Color { r, g, b, a: 1.0 }));
            }
            Backdrop::Image(image) => {
                let behind = self.readable(BACKDROP_SOURCE + slot, image, None)?;
                let grade = Grade::default();
                let step = self.cover(frame.size, frame.is_hdr, &behind, image, grade, target);
                frame.steps.push(step);
            }
            Backdrop::Blur => {
                let (size, [filled, across, blurred]) = self.small(frame.targets, (width, height));
                let step = self.cover(
                    size,
                    frame.is_hdr,
                    source,
                    picture.frame,
                    Grade {
                        color: picture.color,
                        filter: picture.filter,
                    },
                    &filled,
                );
                frame.steps.push(step);
                let (first, second) = look::effect(BACKDROP_BLUR);
                self.add_look(frame, size, first, [&filled, &filled], &across);
                if let Some(second) = second {
                    self.add_look(frame, size, second, [&filled, &across], &blurred);
                }
                let copy = look::transition(TransitionKind::Dissolve, 0.0);
                self.add_look(frame, frame.size, copy, [&blurred, &blurred], target);
            }
        }

        let upright = picture::upright_size(picture.frame);
        let mut drawing = layer::drawing(
            clip_spot(&layout.pose, &layout.placement, upright, width, height),
            &layout.placement,
            &layout.pose,
            layout.green_screen,
            layout.screen,
            picture.frame,
            frame.size,
        );
        if layout.mask.is_some() {
            drawing.params.cut_out();
        }
        let grade = Grade {
            color: picture.color,
            filter: picture.filter,
        };
        self.write_layer(source, picture.frame, grade, &drawing, frame.is_hdr);
        let area = MAX_GRAPHICS + MAX_SHOWN_OVERLAYS + slot;
        self.write_area(area, drawing.corners, width, height);
        frame.steps.push(Step {
            clear: None,
            draw: Some(Draw {
                pipeline: self.pipelines.layer.clone(),
                bind_group: self.layer_bind(source),
                area: Some(area as u32),
            }),
            target: target.clone(),
        });

        Ok(())
    }

    /// `size` is that of the target.
    fn add_look(
        &self,
        frame: &mut StepWriter,
        (width, height): (u32, u32),
        look: Look,
        inputs: [&wgpu::TextureView; 2],
        target: &wgpu::TextureView,
    ) {
        let params = &self.looks[frame.looks];
        frame.looks += 1;
        self.queue.write_buffer(
            params,
            0,
            bytemuck::bytes_of(&look.params(width, height, frame.seconds)),
        );

        let bind_group = bind(
            &self.device,
            &self.pipelines.look,
            &[
                view_resource(inputs[0]),
                view_resource(inputs[1]),
                wgpu::BindingResource::Sampler(&self.sampler),
                params.as_entire_binding(),
            ],
        );

        frame.steps.push(Step {
            clear: Some(wgpu::Color::BLACK),
            draw: Some(Draw {
                pipeline: self.pipelines.look.clone(),
                bind_group,
                area: None,
            }),
            target: target.clone(),
        });
    }

    /// The color and filter of effect layer number `layer`, over the whole picture.
    fn add_grade(
        &self,
        frame: &mut StepWriter,
        layer: usize,
        grade: Grade,
        input: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let params = &self.grades[layer];
        self.queue
            .write_buffer(params, 0, bytemuck::bytes_of(&picture::grade_params(grade)));

        let [params_binding, input_binding] = GRADE_BINDINGS;
        let bind_group = bind_entries(
            &self.device,
            &self.pipelines.grade,
            &[
                wgpu::BindGroupEntry {
                    binding: params_binding,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: input_binding,
                    resource: view_resource(input),
                },
            ],
        );

        frame.steps.push(Step {
            clear: Some(wgpu::Color::BLACK),
            draw: Some(Draw {
                pipeline: self.pipelines.grade.clone(),
                bind_group,
                area: None,
            }),
            target: target.clone(),
        });
    }

    /// Pictures at a part of the size, for what has no detail to lose.
    fn small(
        &self,
        targets: &Targets,
        (width, height): (u32, u32),
    ) -> ((u32, u32), [wgpu::TextureView; 3]) {
        let size = (
            width.div_ceil(BACKDROP_PART),
            height.div_ceil(BACKDROP_PART),
        );
        let pictures = targets
            .small
            .get_or_init(|| std::array::from_fn(|_| working_picture(&self.device, size.0, size.1)))
            .clone();

        (size, pictures)
    }

    fn scratch<'a>(
        &self,
        targets: &'a Targets,
        width: u32,
        height: u32,
    ) -> &'a [wgpu::TextureView; SCRATCH_PICTURES] {
        targets
            .scratch
            .get_or_init(|| std::array::from_fn(|_| working_picture(&self.device, width, height)))
    }

    fn read(
        &self,
        targets: &Targets,
        submission: Option<wgpu::SubmissionIndex>,
    ) -> Result<Vec<Vec<u8>>> {
        let (sender, receiver) = mpsc::channel();
        targets
            .readback
            .map_async(wgpu::MapMode::Read, .., move |result| {
                let _ = sender.send(result);
            });
        self.device.poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(self.readback_timeout),
        })?;
        receiver
            .try_recv()
            .context("the frame was not read back")??;
        if let Some(failure) = self.failure.get() {
            bail!("the GPU failed to draw the frame: {failure}");
        }

        let planes = {
            let mapped = targets.readback.get_mapped_range(..)?;
            targets
                .planes
                .iter()
                .map(|plane| {
                    let rows = plane.texture.height() as usize;
                    let mut bytes = Vec::with_capacity(plane.row_bytes as usize * rows);
                    for row in mapped[plane.offset as usize..]
                        .chunks(plane.padded_row_bytes as usize)
                        .take(rows)
                    {
                        bytes.extend_from_slice(&row[..plane.row_bytes as usize]);
                    }
                    bytes
                })
                .collect()
        };
        targets.readback.unmap();

        Ok(planes)
    }

    fn upload(&mut self, slot: usize, frame: &VideoFrame, mask: Option<&Mask>) -> Source {
        let size = (frame.width, frame.height, frame.layout);
        let mask_side = mask.map_or(1, |mask| mask.side);
        let source = match self.sources[slot].take() {
            Some(source) if source.size == size && source.mask_side == mask_side => source,
            _ => self.create_source(size, mask_side),
        };
        if let Some(mask) = mask {
            write(&self.queue, &source.mask, &mask.values, mask.side);
        }

        let sample_bytes = match frame.layout {
            PixelLayout::Nv12 => 1,
            PixelLayout::P010 => 2,
            PixelLayout::Rgba => 4,
        };
        write(
            &self.queue,
            &source.luma,
            &frame.luma,
            frame.width * sample_bytes,
        );
        if frame.layout != PixelLayout::Rgba {
            write(
                &self.queue,
                &source.chroma,
                &frame.chroma,
                frame.width.div_ceil(2) * 2 * sample_bytes,
            );
        }
        self.sources[slot] = Some(source.clone());

        source
    }

    fn create_source(&self, size: (u32, u32, PixelLayout), mask_side: u32) -> Source {
        let (width, height, layout) = size;
        let (luma_format, chroma_format) = match layout {
            PixelLayout::Nv12 => (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm),
            PixelLayout::P010 => (
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::Rg16Unorm,
            ),
            PixelLayout::Rgba => (
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Rg8Unorm,
            ),
        };
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let luma = texture(&self.device, width, height, luma_format, usage);
        let chroma = texture(
            &self.device,
            width.div_ceil(2),
            height.div_ceil(2),
            chroma_format,
            usage,
        );
        let uniform = |size| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("picture"),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let format = wgpu::TextureFormat::R8Unorm;
        let mask = texture(&self.device, mask_side, mask_side, format, usage);
        let picture_params = uniform(size_of::<PictureParams>());
        let layer_params = uniform(size_of::<PictureParams>());
        let layer = uniform(size_of::<LayerParams>());
        let (luma_view, chroma_view) = (view(&luma), view(&chroma));
        let picture_bind = bind(
            &self.device,
            &self.pipelines.picture,
            &[
                view_resource(&luma_view),
                view_resource(&chroma_view),
                wgpu::BindingResource::Sampler(&self.sampler),
                picture_params.as_entire_binding(),
            ],
        );

        Source {
            size,
            mask_side,
            mask,
            luma,
            chroma,
            picture_params,
            layer_params,
            layer,
            picture_bind,
            layer_bind: Arc::new(OnceLock::new()),
        }
    }

    fn layer_bind(&self, source: &Source) -> wgpu::BindGroup {
        source
            .layer_bind
            .get_or_init(|| {
                bind(
                    &self.device,
                    &self.pipelines.layer,
                    &[
                        view_resource(&view(&source.luma)),
                        view_resource(&view(&source.chroma)),
                        wgpu::BindingResource::Sampler(&self.sampler),
                        source.layer_params.as_entire_binding(),
                        source.layer.as_entire_binding(),
                        view_resource(&view(&source.mask)),
                    ],
                )
            })
            .clone()
    }

    fn targets(&mut self, width: u32, height: u32, output: Output) -> Targets {
        let (device, pipelines, encoding) = (&self.device, &self.pipelines, &self.encoding);
        let make = || {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
            let working = working_picture(device, width, height);
            let half = (width.div_ceil(2), height.div_ceil(2));
            let planes = match output {
                Output::Bgra8 => vec![(
                    &pipelines.bgra,
                    (width, height),
                    wgpu::TextureFormat::Bgra8Unorm,
                )],
                Output::P010Hlg => vec![
                    (
                        &pipelines.p010[0],
                        (width, height),
                        wgpu::TextureFormat::R16Uint,
                    ),
                    (&pipelines.p010[1], half, wgpu::TextureFormat::Rg16Uint),
                ],
                Output::Nv12 => vec![
                    (
                        &pipelines.nv12[0],
                        (width, height),
                        wgpu::TextureFormat::R8Unorm,
                    ),
                    (&pipelines.nv12[1], half, wgpu::TextureFormat::Rg8Unorm),
                ],
            };

            let mut offset = 0;
            let planes: Vec<Plane> = planes
                .into_iter()
                .map(|(pipeline, (width, height), format)| {
                    let texture = texture(
                        device,
                        width,
                        height,
                        format,
                        usage | wgpu::TextureUsages::COPY_SRC,
                    );
                    let row_bytes = width * format.block_copy_size(None).unwrap_or(4);
                    let padded_row_bytes =
                        row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
                    let plane = Plane {
                        pipeline: (**pipeline).clone(),
                        bind_group: bind(
                            device,
                            pipeline,
                            &[view_resource(&working), encoding.as_entire_binding()],
                        ),
                        texture,
                        offset,
                        row_bytes,
                        padded_row_bytes,
                    };
                    offset += u64::from(padded_row_bytes) * u64::from(height);
                    plane
                })
                .collect();
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size: offset,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });

            Targets {
                working,
                scratch: Arc::new(OnceLock::new()),
                small: Arc::new(OnceLock::new()),
                planes,
                readback,
            }
        };

        self.targets
            .get_or_insert_with((width, height, output), make)
            .clone()
    }

    /// The texts come first in the buffer, then the overlays, then the placed clips.
    fn write_areas(&self, texts: &[Placed], width: u32, height: u32) {
        for (index, placed) in texts.iter().enumerate() {
            let image = &placed.image;
            let left = placed.x - image.padding as i32;
            let top = placed.y - image.padding as i32;
            let corners = [
                left as f32,
                top as f32,
                (left + image.width as i32) as f32,
                (top + image.height as i32) as f32,
            ];
            self.write_area(index, corners, width, height);
        }
    }

    fn write_area(
        &self,
        index: usize,
        [left, top, right, bottom]: [f32; 4],
        width: u32,
        height: u32,
    ) {
        let across = |x: f32| x / width as f32 * 2.0 - 1.0;
        let down = |y: f32| 1.0 - y / height as f32 * 2.0;
        let area = [across(left), down(top), across(right), down(bottom)];

        self.queue.write_buffer(
            &self.areas,
            AREA_BYTES * index as u64,
            bytemuck::cast_slice(&area),
        );
    }

    fn write_encoding(&self, output: Output) {
        let (depth, unit, matrix) = match output {
            Output::Bgra8 | Output::Nv12 => (1.0, 1.0 / 255.0, Matrix::Bt709),
            // P010 keeps its 10 bits at the top of each sample.
            Output::P010Hlg => (4.0, 64.0, Matrix::Bt2020),
        };
        let [kr, kb] = picture::weights(matrix);
        let encoding: [f32; 7] = [
            219.0 * depth,
            16.0 * depth,
            224.0 * depth,
            128.0 * depth,
            kr,
            kb,
            unit,
        ];

        let mut bytes = [0; ENCODING_BYTES as usize];
        bytes[..28].copy_from_slice(bytemuck::cast_slice(&encoding));
        bytes[28..].copy_from_slice(&u32::from(output == Output::P010Hlg).to_ne_bytes());
        self.queue.write_buffer(&self.encoding, 0, &bytes);
    }
}

/// The draws of one frame while they are being put together.
struct StepWriter<'a> {
    targets: &'a Targets,
    size: (u32, u32),
    seconds: f32,
    is_hdr: bool,
    steps: Vec<Step>,
    looks: usize,
}

impl Step {
    fn draw(&self, pass: &mut wgpu::RenderPass, areas: &wgpu::Buffer) {
        let Some(draw) = &self.draw else {
            return;
        };

        pass.set_pipeline(&draw.pipeline);
        pass.set_bind_group(0, &draw.bind_group, &[]);
        match draw.area {
            Some(index) => {
                pass.set_vertex_buffer(0, areas.slice(..));
                pass.draw(0..4, index..index + 1);
            }
            None => pass.draw(0..3, 0..1),
        }
    }
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let output = |entry, format: wgpu::TextureFormat| {
            lazy_pipeline(
                device,
                concat!(
                    include_str!("../../../shaders/color.wgsl"),
                    include_str!("../../../shaders/output.wgsl"),
                ),
                ("vs_fullscreen", entry),
                format.into(),
                false,
            )
        };
        let premultiplied = wgpu::ColorTargetState {
            format: WORKING_FORMAT,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        };

        Self {
            layer: lazy_pipeline(
                device,
                concat!(
                    include_str!("../../../shaders/color.wgsl"),
                    include_str!("../../../shaders/picture.wgsl"),
                    include_str!("../../../shaders/layer.wgsl"),
                ),
                ("vs_layer", "fs_layer"),
                premultiplied.clone(),
                true,
            ),
            picture: lazy_pipeline(
                device,
                concat!(
                    include_str!("../../../shaders/color.wgsl"),
                    include_str!("../../../shaders/picture.wgsl"),
                ),
                ("vs_fullscreen", "fs_picture"),
                WORKING_FORMAT.into(),
                false,
            ),
            grade: lazy_pipeline(
                device,
                concat!(
                    include_str!("../../../shaders/color.wgsl"),
                    include_str!("../../../shaders/picture.wgsl"),
                ),
                ("vs_fullscreen", "fs_grade"),
                WORKING_FORMAT.into(),
                false,
            ),
            look: lazy_pipeline(
                device,
                concat!(
                    include_str!("../../../shaders/color.wgsl"),
                    include_str!("../../../shaders/look.wgsl"),
                ),
                ("vs_fullscreen", "fs_look"),
                WORKING_FORMAT.into(),
                false,
            ),
            overlay: lazy_pipeline(
                device,
                include_str!("../../../shaders/overlay.wgsl"),
                ("vs_overlay", "fs_overlay"),
                premultiplied,
                true,
            ),
            bgra: output("fs_rgb", wgpu::TextureFormat::Bgra8Unorm),
            nv12: [
                output("fs_luma", wgpu::TextureFormat::R8Unorm),
                output("fs_chroma", wgpu::TextureFormat::Rg8Unorm),
            ],
            p010: [
                output("fs_luma_10", wgpu::TextureFormat::R16Uint),
                output("fs_chroma_10", wgpu::TextureFormat::Rg16Uint),
            ],
        }
    }
}

fn lazy_pipeline(
    device: &wgpu::Device,
    shader: &'static str,
    entries: (&'static str, &'static str),
    target: wgpu::ColorTargetState,
    has_areas: bool,
) -> Pipeline {
    let device = device.clone();
    LazyLock::new(Box::new(move || {
        pipeline(&device, shader, entries, target, has_areas)
    }))
}

fn pipeline(
    device: &wgpu::Device,
    shader: &str,
    entries: (&str, &str),
    target: wgpu::ColorTargetState,
    has_areas: bool,
) -> wgpu::RenderPipeline {
    let module = &device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let area_attributes = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 0,
        shader_location: 0,
    }];
    let areas = [Some(wgpu::VertexBufferLayout {
        array_stride: AREA_BYTES,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &area_attributes,
    })];
    let (topology, buffers) = if has_areas {
        (wgpu::PrimitiveTopology::TriangleStrip, &areas[..])
    } else {
        (wgpu::PrimitiveTopology::TriangleList, &[][..])
    };

    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entries.1),
        layout: None,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(entries.0),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entries.1),
            compilation_options: Default::default(),
            targets: &[Some(target)],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn working_picture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
    view(&texture(
        device,
        width,
        height,
        WORKING_FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    ))
}

fn view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&Default::default())
}

fn view_resource(view: &wgpu::TextureView) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::TextureView(view)
}

/// Binds `resources` in the order of their binding numbers.
fn bind(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    resources: &[wgpu::BindingResource],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();

    bind_entries(device, pipeline, &entries)
}

fn bind_entries(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    entries: &[wgpu::BindGroupEntry],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries,
    })
}

fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], bytes_per_row: u32) {
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: None,
        },
        texture.size(),
    );
}

fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    clear: Option<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
