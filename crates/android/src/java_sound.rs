use std::path::Path;
use std::slice;

use anyhow::Result;
use editor_sound::{AudioMixer, waveform};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JByteBuffer, JClass, JString};
use jni::refs::Global;
use jni::sys::jlong;
use jni::{Env, EnvUnowned, JavaVM, bind_java_type};

use crate::java::{Failure, session};
use crate::{Block, BlockDecoder, BlockSound};

const SHORT_BYTES: usize = size_of::<i16>();
const FLOAT_BYTES: usize = size_of::<f32>();

bind_java_type! {
    SoundDecoder => editor.app.SoundDecoder,
    methods {
        static fn open(path: JString) -> SoundDecoder,
        fn seek(micros: jlong),
        fn next() -> JByteBuffer,
        fn block_micros() -> jlong,
        fn rate() -> jint,
        fn channels() -> jint,
        fn is_float() -> jboolean,
        fn close(),
    },
}

/// The decoder of the phone, which is a Java object.
pub(crate) struct PhoneDecoder(Global<SoundDecoder<'static>>);

pub(crate) type PhoneSound = BlockSound<PhoneDecoder>;
type Mixer = AudioMixer<PhoneSound>;

impl BlockDecoder for PhoneDecoder {
    fn open(path: &Path) -> Result<Option<Self>> {
        call(|env| {
            let path = JString::from_str(env, path.to_string_lossy())?;
            let decoder = SoundDecoder::open(env, &path)?;
            if decoder.is_null() {
                return Ok(None);
            }
            Ok(Some(Self(env.new_global_ref(decoder)?)))
        })
    }

    fn seek(&mut self, micros: i64) -> Result<()> {
        call(|env| self.0.seek(env, micros))
    }

    fn next(&mut self, samples: &mut Vec<f32>) -> Result<Option<Block>> {
        call(|env| {
            let bytes = self.0.next(env)?;
            if bytes.is_null() {
                return Ok(None);
            }

            let (address, length) = (
                env.get_direct_buffer_address(&bytes)?,
                env.get_direct_buffer_capacity(&bytes)?,
            );
            // SAFETY: a direct buffer lives as long as its reference, and the decoder reuses it
            // only in the next call of this object.
            let bytes = unsafe { slice::from_raw_parts(address, length) };
            if self.0.is_float(env)? {
                let floats = bytes.as_chunks::<FLOAT_BYTES>().0;
                samples.extend(floats.iter().map(|bytes| f32::from_ne_bytes(*bytes)));
            } else {
                let shorts = bytes.as_chunks::<SHORT_BYTES>().0;
                let scale = -f32::from(i16::MIN);
                samples.extend(
                    shorts
                        .iter()
                        .map(|bytes| f32::from(i16::from_ne_bytes(*bytes)) / scale),
                );
            }

            Ok(Some(Block {
                micros: self.0.block_micros(env)?,
                rate: self.0.rate(env)? as u32,
                channels: self.0.channels(env)? as usize,
            }))
        })
    }
}

impl Drop for PhoneDecoder {
    fn drop(&mut self) {
        // A decoder that fails to close has nothing more to give.
        let _ = call(|env| self.0.close(env));
    }
}

/// Runs on the thread of a native call, so the thread already belongs to Java. A Java exception
/// becomes an error and is no longer pending.
fn call<T>(run: impl FnOnce(&mut Env) -> jni::errors::Result<T>) -> Result<T> {
    JavaVM::singleton()?.attach_current_thread(|env| {
        run(env).map_err(|error| env.exception_catch().err().unwrap_or(error).into())
    })
}

/// Fifty loudness values for each second of a file, 0 to 255. Empty for a file without sound.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_waveform<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> JByteArray<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let path = path.try_to_string(env)?;
            let peaks = waveform::<PhoneSound>(Path::new(&path))?;
            Ok(env.byte_array_from_slice(&peaks)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The sound of an open project from a frame on. It does not follow later edits.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_openSound<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from_frame: jlong,
) -> jlong {
    unowned_env
        .with_env(|_| -> Result<_, Failure> {
            let mixer: Mixer = session(handle).sound(from_frame)?;
            Ok(Box::into_raw(Box::new(mixer)) as jlong)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Fills the whole buffer with stereo floats; silence after the end.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_readSound<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sound: jlong,
    samples: JByteBuffer<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let address = env.get_direct_buffer_address(&samples)?.cast::<f32>();
            let capacity = env.get_direct_buffer_capacity(&samples)? / FLOAT_BYTES;
            if !address.is_aligned() {
                return Err(anyhow::anyhow!("the sound buffer is not aligned").into());
            }

            // SAFETY: a writable aligned direct buffer of this capacity that Kotlin, its only
            // owner, does not touch during the call.
            let samples = unsafe { slice::from_raw_parts_mut(address, capacity) };
            // SAFETY: the pointer comes from `openSound`, and Kotlin uses it on one thread until
            // `closeSound`.
            let mixer = unsafe { &mut *(sound as *mut Mixer) };
            mixer.fill(samples)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_closeSound<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sound: jlong,
) {
    unowned_env
        .with_env(|_| -> Result<_, Failure> {
            // SAFETY: the pointer comes from `openSound`, and Kotlin forgets it with this call.
            drop(unsafe { Box::from_raw(sound as *mut Mixer) });
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
