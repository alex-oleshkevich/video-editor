use std::ffi::{CStr, CString};
use std::fmt::{self, Debug, Display, Formatter};
use std::ops::Range;
use std::ptr;
use std::sync::{Once, OnceLock};

use anyhow::{Result, bail};
use ffmpeg::codec::{self, packet};
use ffmpeg::format::context::Input;
use ffmpeg::format::stream::{Stream, StreamMut};
use ffmpeg::format::{Pixel, Sample, sample};
use ffmpeg::software::scaling;
use ffmpeg::{ffi, frame};
use ffmpeg_next as ffmpeg;
use tracing::warn;

use editor_core::Matrix;

// VA-API surfaces the decoder keeps beyond its own: the shown picture and the one after it.
const EXTRA_SURFACES: i32 = 4;
const ENCODER_SURFACES: i32 = 20;
// Linux numbers render nodes from 128; eight is more cards than a computer has.
const RENDER_NODES: Range<u32> = 128..136;

pub struct SourceReadError {
    pub name: String,
    error: ffmpeg::Error,
}

impl SourceReadError {
    pub(crate) fn new(name: String, error: ffmpeg::Error) -> Self {
        Self { name, error }
    }
}

impl Debug for SourceReadError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

impl Display for SourceReadError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "cannot read the source media: {}", self.error)
    }
}

impl std::error::Error for SourceReadError {}

pub(crate) fn read_packet(
    input: &mut Input,
    packet: &mut ffmpeg::Packet,
    name: &str,
) -> Result<bool> {
    // FFmpeg reads over the last packet without freeing it.
    unsafe { ffi::av_packet_unref(packet::Mut::as_mut_ptr(packet)) };

    match packet.read(input) {
        Ok(()) => Ok(true),
        Err(ffmpeg::Error::Eof) => Ok(false),
        Err(error) => Err(SourceReadError::new(name.into(), error).into()),
    }
}

pub(crate) fn init() {
    static INIT: Once = Once::new();

    INIT.call_once(|| {
        // Fills the table of error texts; it cannot fail.
        let _ = ffmpeg::init();
        // FFmpeg's own log prints full paths.
        unsafe { ffi::av_log_set_level(ffi::AV_LOG_QUIET) };
    });
}

fn check(code: i32) -> Result<(), ffmpeg::Error> {
    if code < 0 {
        Err(ffmpeg::Error::from(code))
    } else {
        Ok(())
    }
}

pub(crate) struct HwDevice(*mut ffi::AVBufferRef);

// SAFETY: an AVBufferRef is reference counted atomically, and the device is only read after creation.
unsafe impl Send for HwDevice {}
unsafe impl Sync for HwDevice {}

impl Drop for HwDevice {
    fn drop(&mut self) {
        unsafe { ffi::av_buffer_unref(&mut self.0) };
    }
}

/// The device the decoders share.
pub(crate) fn vaapi_device() -> Option<&'static HwDevice> {
    static DEVICE: OnceLock<Option<HwDevice>> = OnceLock::new();

    DEVICE.get_or_init(new_vaapi_device).as_ref()
}

// An encoder needs its own device: the driver keeps rate-control state on it, and a VP9 export
// that followed another one got a third of its bit rate.
pub(crate) fn new_vaapi_device() -> Option<HwDevice> {
    init();

    let code = match open_vaapi_device(None) {
        Ok(device) => return Some(device),
        Err(code) => code,
    };

    // FFmpeg tries only the first render node it can open, and that card may have no VA-API.
    let other = RENDER_NODES.into_iter().find_map(|number| {
        let node = CString::new(format!("/dev/dri/renderD{number}")).ok()?;
        let device = open_vaapi_device(Some(&node)).ok()?;
        warn!(
            code,
            number, "the default VA-API device failed, using another card"
        );
        Some(device)
    });
    if other.is_none() {
        warn!(code, "there is no VA-API device");
    }

    other
}

fn open_vaapi_device(node: Option<&CStr>) -> Result<HwDevice, i32> {
    let mut device = ptr::null_mut();
    let created = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut device,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            node.map_or(ptr::null(), CStr::as_ptr),
            ptr::null_mut(),
            0,
        )
    };

    if created < 0 {
        Err(created)
    } else {
        Ok(HwDevice(device))
    }
}

unsafe extern "C" fn prefer_vaapi(
    context: *mut ffi::AVCodecContext,
    formats: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    let mut next = formats;

    // SAFETY: FFmpeg passes a list that ends with AV_PIX_FMT_NONE.
    unsafe {
        while *next != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if *next == ffi::AVPixelFormat::AV_PIX_FMT_VAAPI {
                return *next;
            }
            next = next.add(1);
        }

        ffi::avcodec_default_get_format(context, formats)
    }
}

/// When the stream's profile is not supported, FFmpeg asks again and gets a software format.
pub(crate) fn decode_with(context: &mut codec::Context, device: &HwDevice) {
    unsafe {
        let context = context.as_mut_ptr();
        (*context).hw_device_ctx = ffi::av_buffer_ref(device.0);
        (*context).get_format = Some(prefer_vaapi);
        (*context).extra_hw_frames = EXTRA_SURFACES;
    }
}

pub(crate) fn limit_pixels(context: &mut codec::Context, max_pixels: i64) {
    unsafe { (*context.as_mut_ptr()).max_pixels = max_pixels };
}

/// Makes a VA-API surface readable as an NV12 or P010 frame.
pub(crate) fn download(surface: &frame::Video) -> Result<frame::Video, ffmpeg::Error> {
    let mut picture = frame::Video::empty();

    // shortcut: mapping beats copying on Intel; a card with its own memory may not, measure there.
    let flags = ffi::AV_HWFRAME_MAP_READ as i32 | ffi::AV_HWFRAME_MAP_DIRECT as i32;
    let mapped = unsafe { ffi::av_hwframe_map(picture.as_mut_ptr(), surface.as_ptr(), flags) };
    if mapped < 0 {
        picture = frame::Video::empty();
        unsafe {
            check(ffi::av_hwframe_transfer_data(
                picture.as_mut_ptr(),
                surface.as_ptr(),
                0,
            ))?;
        }
    }

    Ok(picture)
}

pub(crate) struct HwFrames(*mut ffi::AVBufferRef);

// SAFETY: the pool behind the AVBufferRef is thread safe and this handle is owned.
unsafe impl Send for HwFrames {}

impl HwFrames {
    pub(crate) fn new(
        device: &HwDevice,
        format: Pixel,
        width: u32,
        height: u32,
    ) -> Result<Self, ffmpeg::Error> {
        unsafe {
            let frames = Self(ffi::av_hwframe_ctx_alloc(device.0));
            if frames.0.is_null() {
                return Err(ffmpeg::Error::Unknown);
            }

            let context = (*frames.0).data.cast::<ffi::AVHWFramesContext>();
            (*context).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*context).sw_format = format.into();
            (*context).width = width as i32;
            (*context).height = height as i32;
            (*context).initial_pool_size = ENCODER_SURFACES;
            check(ffi::av_hwframe_ctx_init(frames.0))?;

            Ok(frames)
        }
    }

    pub(crate) fn attach(&self, context: &mut codec::Context) {
        unsafe { (*context.as_mut_ptr()).hw_frames_ctx = ffi::av_buffer_ref(self.0) };
    }

    pub(crate) fn upload(&self, picture: &frame::Video) -> Result<frame::Video, ffmpeg::Error> {
        let mut surface = frame::Video::empty();

        unsafe {
            check(ffi::av_hwframe_get_buffer(self.0, surface.as_mut_ptr(), 0))?;
            check(ffi::av_hwframe_transfer_data(
                surface.as_mut_ptr(),
                picture.as_ptr(),
                0,
            ))?;
            check(ffi::av_frame_copy_props(
                surface.as_mut_ptr(),
                picture.as_ptr(),
            ))?;
        }

        Ok(surface)
    }
}

impl Drop for HwFrames {
    fn drop(&mut self) {
        unsafe { ffi::av_buffer_unref(&mut self.0) };
    }
}

pub(crate) fn has_alpha(format: Pixel) -> bool {
    let descriptor = unsafe { ffi::av_pix_fmt_desc_get(format.into()) };
    // A palette can hold transparent colors.
    let alpha = ffi::AV_PIX_FMT_FLAG_ALPHA | ffi::AV_PIX_FMT_FLAG_PAL;

    !descriptor.is_null() && unsafe { (*descriptor).flags } & alpha as u64 != 0
}

/// Bits per component, and whether the format holds RGB.
pub(crate) fn pixel_info(format: Pixel) -> (i32, bool) {
    let descriptor = unsafe { ffi::av_pix_fmt_desc_get(format.into()) };
    if descriptor.is_null() {
        return (8, false);
    }

    unsafe {
        let is_rgb = (*descriptor).flags & ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0;

        ((*descriptor).comp[0].depth, is_rgb)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Shape {
    pub(crate) format: Pixel,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) is_full_range: bool,
}

pub(crate) struct Scaler {
    context: scaling::Context,
    source: Shape,
    target: Shape,
}

// SAFETY: an SwsContext has no thread affinity and `&mut self` keeps it to one thread at a time.
unsafe impl Send for Scaler {}

impl Scaler {
    fn new(source: Shape, target: Shape, matrix: Matrix) -> Result<Self, ffmpeg::Error> {
        let mut context = scaling::Context::get(
            source.format,
            source.width,
            source.height,
            target.format,
            target.width,
            target.height,
            scaling::Flags::BILINEAR,
        )?;
        let colorspace = match matrix {
            Matrix::Bt601 => ffi::SWS_CS_ITU601,
            Matrix::Bt709 => ffi::SWS_CS_ITU709,
            Matrix::Bt2020 => ffi::SWS_CS_BT2020,
        };

        unsafe {
            let coefficients = ffi::sws_getCoefficients(colorspace);
            // Returns -1 for a YUV to YUV pair, after it has stored both ranges.
            ffi::sws_setColorspaceDetails(
                context.as_mut_ptr(),
                coefficients,
                i32::from(source.is_full_range),
                coefficients,
                i32::from(target.is_full_range),
                0,
                1 << 16,
                1 << 16,
            );
        }

        Ok(Self {
            context,
            source,
            target,
        })
    }

    /// Converts `picture`, keeping the context in `cache` while the shapes stay the same.
    pub(crate) fn convert(
        cache: &mut Option<Self>,
        picture: &frame::Video,
        source: Shape,
        target: Shape,
        matrix: Matrix,
    ) -> Result<frame::Video, ffmpeg::Error> {
        let scaler = match cache {
            Some(scaler) if scaler.source == source && scaler.target == target => scaler,
            _ => cache.insert(Self::new(source, target, matrix)?),
        };
        let mut converted = frame::Video::empty();
        scaler.context.run(picture, &mut converted)?;

        Ok(converted)
    }
}

pub(crate) struct Resampler {
    context: *mut ffi::SwrContext,
    format: Sample,
    rate: u32,
    channels: i32,
}

// SAFETY: an SwrContext has no thread affinity and `&mut self` keeps it to one thread at a time.
unsafe impl Send for Resampler {}

impl Resampler {
    pub(crate) fn new(audio: &frame::Audio, output_rate: u32) -> Result<Self> {
        let channels = unsafe { (*audio.as_ptr()).ch_layout.nb_channels };
        if channels <= 0 || audio.rate() == 0 {
            bail!("the sound has no channels or no sample rate");
        }

        let mut context = ptr::null_mut();

        unsafe {
            let mut input_layout = (*audio.as_ptr()).ch_layout;
            if input_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                ffi::av_channel_layout_default(&mut input_layout, channels);
            }
            let mut output_layout = std::mem::zeroed();
            ffi::av_channel_layout_default(&mut output_layout, 2);

            check(ffi::swr_alloc_set_opts2(
                &mut context,
                &output_layout,
                Sample::F32(sample::Type::Packed).into(),
                output_rate as i32,
                &input_layout,
                audio.format().into(),
                i32::try_from(audio.rate())?,
                0,
                ptr::null_mut(),
            ))?;
        }

        let resampler = Self {
            context,
            format: audio.format(),
            rate: audio.rate(),
            channels,
        };
        check(unsafe { ffi::swr_init(resampler.context) })?;

        Ok(resampler)
    }

    pub(crate) fn accepts(&self, audio: &frame::Audio) -> bool {
        let channels = unsafe { (*audio.as_ptr()).ch_layout.nb_channels };

        audio.format() == self.format && audio.rate() == self.rate && channels == self.channels
    }

    /// Appends the converted samples. `None` drains what the resampler still holds.
    pub(crate) fn convert(
        &mut self,
        audio: Option<&frame::Audio>,
        output: &mut Vec<f32>,
    ) -> Result<(), ffmpeg::Error> {
        let (input, count) = match audio {
            Some(audio) => unsafe {
                (
                    (*audio.as_ptr())
                        .extended_data
                        .cast::<*const u8>()
                        .cast_const(),
                    audio.samples() as i32,
                )
            },
            None => (ptr::null(), 0),
        };
        let capacity = unsafe { ffi::swr_get_out_samples(self.context, count) };
        check(capacity)?;

        let start = output.len();
        output.resize(start + capacity as usize * 2, 0.0);
        let target = [output[start..].as_mut_ptr().cast::<u8>()];

        // SAFETY: `target` has room for `capacity` stereo pairs and `input` holds `count` samples.
        let written =
            unsafe { ffi::swr_convert(self.context, target.as_ptr(), capacity, input, count) };
        output.truncate(start + written.max(0) as usize * 2);

        check(written)
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { ffi::swr_free(&mut self.context) };
    }
}

pub(crate) fn clockwise_degrees(matrix: &[u8]) -> Option<f64> {
    let mut values = [0i32; 9];
    let bytes = matrix.get(..size_of_val(&values))?;
    for (value, chunk) in values.iter_mut().zip(bytes.as_chunks().0) {
        *value = i32::from_ne_bytes(*chunk);
    }

    let counterclockwise = unsafe { ffi::av_display_rotation_get(values.as_ptr()) };

    counterclockwise.is_finite().then(|| -counterclockwise)
}

pub(crate) fn stream_matrix(stream: &Stream) -> Option<f64> {
    stream
        .side_data()
        .find(|data| data.kind() == packet::side_data::Type::DisplayMatrix)
        .and_then(|data| clockwise_degrees(data.data()))
}

pub(crate) fn frame_matrix(picture: &frame::Video) -> Option<f64> {
    picture
        .side_data(frame::side_data::Type::DisplayMatrix)
        .and_then(|data| clockwise_degrees(data.data()))
}

pub(crate) fn picture_parameters(
    stream: &Stream,
) -> (i32, i32, ffmpeg::color::TransferCharacteristic) {
    let parameters = stream.parameters();

    unsafe {
        let parameters = parameters.as_ptr();

        (
            (*parameters).width,
            (*parameters).height,
            (*parameters).color_trc.into(),
        )
    }
}

pub(crate) fn keyframe_before(input: &mut Input, stream: usize, timestamp: i64) -> Option<i64> {
    unsafe {
        let context = input.as_mut_ptr();
        if stream >= (*context).nb_streams as usize {
            return None;
        }
        let entry = ffi::avformat_index_get_entry_from_timestamp(
            *(*context).streams.add(stream),
            timestamp,
            ffi::AVSEEK_FLAG_BACKWARD,
        );

        entry.as_ref().map(|entry| entry.timestamp)
    }
}

pub(crate) fn set_codec_tag(stream: &mut StreamMut, tag: [u8; 4]) {
    unsafe { (*(*stream.as_mut_ptr()).codecpar).codec_tag = u32::from_le_bytes(tag) };
}
