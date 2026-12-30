mod analysis;
mod apple_log;
mod audio;
mod cutout;
mod decoder;
mod denoise;
mod export;
mod loudness;
mod memory;
mod mixer;
mod picture;
mod priority;
mod probe;
mod raw;
mod sound_of;

pub use analysis::{
    Analysis, Beats, PictureMeasures, Scene, SoundMeasures, analyze, auto_color, download,
    matched_color, measure_picture,
};
pub use audio::{PEAKS_PER_SECOND, SAMPLE_RATE, levels, waveform};
pub use cutout::{CutOutProgress, MASK_SIDE, MaskCache, Matting, UsedRange, make_masks};
pub use decoder::Decoder;
pub use editor_core::PartFile;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use editor_speech::speech_worker;
pub use editor_speech::{
    LOCAL_MODELS, Model, Span, SpeechOptions, Transcript, Word, fillers, pauses, quiet_level,
    repeats, speech_runs_here,
};
pub use export::{
    AudioCodec, Content, ExportFailure, ExportSettings, Exporter, VideoCodec, available_codecs,
    can_encode_audio, can_encode_video, forget_failed_trials, is_software_av1, save_still,
    tried_video,
};
pub use loudness::{Balance, Evened, Leveler, balance, even_loudness, loudness, meme_volume};
pub use memory::give_memory_back;
pub use mixer::AudioMixer;
pub use picture::{Thumbnail, thumbnails};
pub use priority::lower_priority;
pub use probe::{ProbedMedia, probe};
pub use raw::SourceReadError;
pub use sound_of::with_sound_of;

// The app decodes and mixes on background threads.
const _: () = {
    const fn can_move_between_threads<T: Send>() {}
    can_move_between_threads::<Decoder>();
    can_move_between_threads::<AudioMixer>();
    can_move_between_threads::<Exporter>();
};
