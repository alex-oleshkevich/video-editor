use std::path::PathBuf;

use anyhow::Context;
use editor_core::CaptionId;
use editor_speech::{SMALL_MODEL, speech_runs_here};
use jni::EnvUnowned;
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong};
use serde::Serialize;

use crate::java::{Failure, session};
use crate::java_sound::PhoneSound;
use crate::{Listening, Recogniser};

/// The speech model that the app downloads.
#[derive(Serialize)]
struct SpeechModel {
    file: &'static str,
    size: u64,
    sha256: &'static str,
    url: &'static str,
    runs_here: bool,
}

/// A JSON `SpeechModel`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_speechModel<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let model = SpeechModel {
                file: SMALL_MODEL.file,
                size: SMALL_MODEL.size,
                sha256: SMALL_MODEL.sha256,
                url: SMALL_MODEL.url,
                runs_here: speech_runs_here(),
            };
            let json = serde_json::to_string(&model).context("cannot write the speech model")?;
            Ok(JString::from_str(env, json)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_openListening<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jlong {
    Box::into_raw(Box::new(Listening::default())) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_closeListening<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    listening: jlong,
) {
    // SAFETY: the pointer comes from `openListening`, and Kotlin forgets it with this call.
    drop(unsafe { Box::from_raw(listening as *mut Listening) });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_cancelListening<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    pointer: jlong,
) {
    listening(pointer).cancel();
}

/// Hears the speech of `parts`, a JSON list of `HeardPart`. An empty `language` detects it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_listen<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    pointer: jlong,
    parts: JString<'local>,
    model: JString<'local>,
    language: JString<'local>,
    own_language: JString<'local>,
    cache_folder: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let parts: Vec<_> = serde_json::from_str(&parts.try_to_string(env)?)
                .context("cannot read what to listen to")?;
            let language = language.try_to_string(env)?;
            let recogniser = Recogniser {
                model: PathBuf::from(model.try_to_string(env)?),
                language: (!language.is_empty()).then_some(language),
                own_language: Some(own_language.try_to_string(env)?),
                cache_folder: PathBuf::from(cache_folder.try_to_string(env)?),
            };
            listening(pointer).listen::<PhoneSound>(&parts, &recogniser)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A JSON `SpeechProgress`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_listeningProgress<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    pointer: jlong,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let progress = listening(pointer).progress();
            let json = serde_json::to_string(&progress).context("cannot write the progress")?;
            Ok(JString::from_str(env, json)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A JSON list of `HeardPart`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_heardParts<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let parts = session(handle).heard_parts()?;
            let json = serde_json::to_string(&parts).context("cannot write the parts")?;
            Ok(JString::from_str(env, json)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Returns `false` and changes nothing when no speech was heard.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_putCaptions<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    pointer: jlong,
) -> jboolean {
    unowned_env
        .with_env(|_| -> Result<_, Failure> {
            let heard = listening(pointer).heard();
            Ok(session(handle).put_captions(&heard)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The id of the new caption; empty when there is no room for one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_addCaption<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    frame: jlong,
    text: JString<'local>,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let text = text.try_to_string(env)?;
            let caption_id = session(handle).add_caption(frame, &text)?;
            let caption_id = caption_id.map(|caption_id| caption_id.to_string());
            Ok(JString::from_str(env, caption_id.unwrap_or_default())?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_typeCaption<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    caption_id: JString<'local>,
    text: JString<'local>,
    is_same_drag: jboolean,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let caption_id = caption_id_of(&caption_id.try_to_string(env)?)?;
            let text = text.try_to_string(env)?;
            session(handle).type_caption(caption_id, &text, is_same_drag)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Makes a word a key word, or a plain one again.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_markWord<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    caption_id: JString<'local>,
    index: jint,
) {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let caption_id = caption_id_of(&caption_id.try_to_string(env)?)?;
            session(handle).mark_word(caption_id, index as usize)?;
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Returns `false` when there are no new ones.
#[unsafe(no_mangle)]
pub extern "system" fn Java_editor_app_NativeSession_findKeyWords<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jboolean {
    unowned_env
        .with_env(|_| -> Result<_, Failure> { Ok(session(handle).find_key_words()?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

fn caption_id_of(text: &str) -> anyhow::Result<CaptionId> {
    text.parse().context("not a caption id")
}

/// `listen` holds it on one thread while others ask for its progress or cancel it.
fn listening<'a>(pointer: jlong) -> &'a Listening {
    // SAFETY: the pointer comes from `openListening`, and Kotlin closes it after its last use.
    unsafe { &*(pointer as *const Listening) }
}
