use std::path::Path;
use std::slice;
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result, ensure};
use editor_core::{ColorInfo, Edge, Matrix, PixelLayout, Rotation, Transfer, VideoFrame};
use editor_render::{Output, RenderedFrame};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteBuffer, JClass, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::{Env, EnvUnowned};
use thiserror::Error;

use crate::{
    Chroma, Luma, Moment, Session, create_project, pack_nv12, rgba_as_nv12, save, ticks_per_second,
    unpack_plane,
};

const MAX_SIDE: u32 = 8192;

/// Becomes a Java exception with this text.
#[derive(Debug, Error)]
pub(crate) enum Failure {
    #[error("{0:#}")]
    App(#[from] anyhow::Error),
    #[error(transparent)]
    Java(#[from] jni::errors::Error),
}

/// The clock of a video. Fails for a file that is no MP4 or Matroska video.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_ticksPerSecond<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let path = path.try_to_string(env)?;
            Ok(jlong::from(ticks_per_second(Path::new(&path))?))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// `sources` is a JSON list of `Source`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_create<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    folder: JString<'local>,
    name: JString<'local>,
    sources: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sources = serde_json::from_str(&sources.try_to_string(env)?)
                .context("cannot read the sources")?;
            let folder = folder.try_to_string(env)?;
            create_project(Path::new(&folder), &name.try_to_string(env)?, sources)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_open<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    folder: JString<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let session = Session::open(Path::new(&folder.try_to_string(env)?))?;
            Ok(Box::into_raw(Box::new(Mutex::new(session))) as jlong)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_close<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_| -> Result<_, Failure> {
            // SAFETY: the handle comes from `open`, and Kotlin forgets it with this call.
            drop(unsafe { Box::from_raw(handle as *mut Mutex<Session>) });
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A second session with the video as it is now. It is closed like the first one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_snapshot<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    unowned_env
        .with_env(|_| -> Result<_, Failure> {
            let snapshot = session(handle).snapshot()?;
            Ok(Box::into_raw(Box::new(Mutex::new(snapshot))) as jlong)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A JSON `ProjectInfo`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_info<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let info = session(handle).info()?;
            let json = serde_json::to_string(&info).context("cannot write the project info")?;
            Ok(JString::from_str(env, json)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// `operation` is a JSON `Operation` of the core. All steps of a drag after the first come with
/// `is_same_drag`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_apply<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    operation: JString<'local>,
    is_same_drag: jboolean,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let operation = serde_json::from_str(&operation.try_to_string(env)?)
                .context("cannot read the edit")?;
            session(handle).apply(operation, is_same_drag)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_trim<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    clip_id: JString<'local>,
    is_start: jboolean,
    by: jlong,
    is_same_drag: jboolean,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let clip_id = clip_id
                .try_to_string(env)?
                .parse()
                .context("cannot read the clip id")?;
            let edge = if is_start { Edge::Start } else { Edge::End };
            session(handle).trim(clip_id, edge, by, is_same_drag)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// `sources` is a JSON list of `Source`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_insert<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    index: jint,
    sources: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sources = serde_json::from_str(&sources.try_to_string(env)?)
                .context("cannot read the sources")?;
            let index = index.try_into().context("cannot read the place")?;
            session(handle).insert(index, sources)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_undo<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_| -> Result<_, Failure> { Ok(session(handle).undo()?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_redo<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_| -> Result<_, Failure> { Ok(session(handle).redo()?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Writes the edits that wait. Needs no open project, so it does not hold up the preview.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_save<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    unowned_env
        .with_env(|_| -> Result<_, Failure> { Ok(save()?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The pictures to decode for a frame, as a JSON list of `Wanted`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_wanted<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    frame: jlong,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let wanted = session(handle).wanted(frame)?;
            let json = serde_json::to_string(&wanted).context("cannot write the list")?;
            Ok(JString::from_str(env, json)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Takes a picture of the decoder. The buffers start at its first sample; colors are BT.601, 709
/// or 2020 as 601, 709 or 2020.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_editor_app_NativeSession_putVideo<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    moment: JString<'local>,
    width: jint,
    height: jint,
    rotation_degrees: jint,
    matrix: jint,
    is_full_range: jboolean,
    luma: JByteBuffer<'local>,
    luma_stride: jint,
    blue: JByteBuffer<'local>,
    red: JByteBuffer<'local>,
    chroma_stride: jint,
    chroma_pixel_stride: jint,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let moment = read_moment(env, &moment)?;
            let (width, height) = checked_size(width, height)?;
            let chroma = |bytes| Chroma {
                bytes,
                row_stride: chroma_stride as usize,
                pixel_stride: chroma_pixel_stride as usize,
            };
            let (luma, chroma) = pack_nv12(
                &Luma {
                    bytes: bytes(env, &luma)?,
                    row_stride: luma_stride as usize,
                },
                [&chroma(bytes(env, &blue)?), &chroma(bytes(env, &red)?)],
                width as usize,
                height as usize,
            )?;

            session(handle).put(
                moment,
                VideoFrame {
                    width,
                    height,
                    layout: PixelLayout::Nv12,
                    color: ColorInfo {
                        matrix: match matrix {
                            601 => Matrix::Bt601,
                            2020 => Matrix::Bt2020,
                            _ => Matrix::Bt709,
                        },
                        transfer: Transfer::Sdr,
                        is_full_range,
                    },
                    rotation: match rotation_degrees {
                        90 => Rotation::Clockwise90,
                        180 => Rotation::Clockwise180,
                        270 => Rotation::Clockwise270,
                        _ => Rotation::None,
                    },
                    ticks: moment.ticks,
                    luma,
                    chroma,
                },
            );
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Takes a photo: upright RGBA without gaps, with premultiplied alpha when the moment keeps it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_putImage<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    moment: JString<'local>,
    width: jint,
    height: jint,
    pixels: JByteBuffer<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let moment = read_moment(env, &moment)?;
            let (width, height) = checked_size(width, height)?;
            let pixels = bytes(env, &pixels)?;
            if pixels.len() != (width * height * 4) as usize {
                return Err(anyhow::anyhow!("the photo has another size").into());
            }
            let (layout, luma, chroma) = if moment.keeps_alpha {
                (PixelLayout::Rgba, pixels.to_vec(), Vec::new())
            } else {
                let (luma, chroma) = rgba_as_nv12(pixels, width as usize, height as usize)?;
                (PixelLayout::Nv12, luma, chroma)
            };

            session(handle).put(
                moment,
                VideoFrame {
                    width,
                    height,
                    layout,
                    color: ColorInfo {
                        matrix: Matrix::Bt709,
                        transfer: Transfer::Sdr,
                        is_full_range: moment.keeps_alpha,
                    },
                    rotation: Rotation::None,
                    ticks: moment.ticks,
                    luma,
                    chroma,
                },
            );
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Draws a frame into `pixels` as RGBA.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_draw<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    frame: jlong,
    width: jint,
    height: jint,
    pixels: JByteBuffer<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let (width, height) = checked_size(width, height)?;
            let drawn = session(handle).draw(frame, width, height, Output::Bgra8)?;
            let RenderedFrame::Bgra { bytes, .. } = drawn else {
                return Err(anyhow::anyhow!("expected a BGRA frame").into());
            };
            copy_as_rgba(env, &bytes, &pixels)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Draws a frame into an input picture of the encoder: BT.709, limited range. Both sides are even.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_editor_app_NativeSession_drawForVideo<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    frame: jlong,
    width: jint,
    height: jint,
    luma: JByteBuffer<'local>,
    luma_stride: jint,
    blue: JByteBuffer<'local>,
    red: JByteBuffer<'local>,
    chroma_stride: jint,
    chroma_pixel_stride: jint,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let (width, height) = checked_size(width, height)?;
            let drawn = session(handle).draw(frame, width, height, Output::Nv12)?;
            let RenderedFrame::Yuv(picture) = drawn else {
                return Err(anyhow::anyhow!("expected a YUV frame").into());
            };

            let (width, chroma_width) = (width as usize, width as usize / 2);
            unpack_plane(
                &picture.luma,
                1,
                width,
                bytes_mut(env, &luma)?,
                luma_stride as usize,
                1,
            )?;
            // Both colors can lie in the same memory by turns, so only one is borrowed at a time.
            for (first, plane) in [&blue, &red].into_iter().enumerate() {
                unpack_plane(
                    &picture.chroma[first..],
                    2,
                    chroma_width,
                    bytes_mut(env, plane)?,
                    chroma_stride as usize,
                    chroma_pixel_stride as usize,
                )?;
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Android bitmaps are RGBA, the compositor draws BGRA.
fn copy_as_rgba(env: &Env, bgra: &[u8], pixels: &JByteBuffer) -> Result<()> {
    let into = bytes_mut(env, pixels)?;
    ensure!(into.len() == bgra.len(), "the buffer has another size");

    let targets = into.as_chunks_mut::<4>().0;
    for (target, &[blue, green, red, alpha]) in targets.iter_mut().zip(bgra.as_chunks::<4>().0) {
        *target = [red, green, blue, alpha];
    }

    Ok(())
}

pub(crate) fn session<'a>(handle: jlong) -> MutexGuard<'a, Session> {
    // SAFETY: the handle comes from `open`, and Kotlin does not use it after `close`.
    let session = unsafe { &*(handle as *const Mutex<Session>) };
    session.lock().unwrap_or_else(PoisonError::into_inner)
}

fn bytes<'a>(env: &Env, buffer: &'a JByteBuffer) -> Result<&'a [u8]> {
    let address = env.get_direct_buffer_address(buffer)?;
    let capacity = env.get_direct_buffer_capacity(buffer)?;

    // SAFETY: a direct buffer lives as long as its reference, and Kotlin does not change it during
    // the call.
    Ok(unsafe { slice::from_raw_parts(address, capacity) })
}

#[allow(clippy::mut_from_ref)]
fn bytes_mut<'a>(env: &Env, buffer: &'a JByteBuffer) -> Result<&'a mut [u8]> {
    let address = env.get_direct_buffer_address(buffer)?;
    let capacity = env.get_direct_buffer_capacity(buffer)?;

    // SAFETY: a writable direct buffer of this capacity that Kotlin, its only owner, does not
    // touch during the call.
    Ok(unsafe { slice::from_raw_parts_mut(address, capacity) })
}

fn read_moment(env: &Env, moment: &JString) -> Result<Moment> {
    serde_json::from_str(&moment.try_to_string(env)?).context("cannot read the moment")
}

fn checked_size(width: jint, height: jint) -> Result<(u32, u32)> {
    let sides = 1..=MAX_SIDE;
    let (width, height) = (width.try_into()?, height.try_into()?);
    ensure!(
        sides.contains(&width) && sides.contains(&height),
        "a picture of an impossible size"
    );

    Ok((width, height))
}
