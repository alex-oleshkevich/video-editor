mod analysis;
mod apple_log;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use analysis::speech_worker;
mod audio;
mod cutout;
mod decoder;
mod denoise;
mod duck;
mod export;
mod loudness;
mod memory;
mod mixer;
mod part_file;
mod picture;
mod priority;
mod probe;
mod raw;
mod sound_of;
mod stretch;
mod swoosh;

pub use analysis::{
    Analysis, Beats, LOCAL_MODELS, Model, PictureMeasures, Scene, SoundMeasures, Span,
    SpeechOptions, Transcript, Word, analyze, auto_color, download, fillers, matched_color,
    measure_picture, pauses, quiet_level, repeats, speech_runs_here,
};
pub use audio::{PEAKS_PER_SECOND, SAMPLE_RATE, levels, waveform};
pub use cutout::{CutOutProgress, MASK_SIDE, MaskCache, Matting, UsedRange, make_masks};
pub use decoder::Decoder;
pub use export::{
    AudioCodec, Content, ExportFailure, ExportSettings, Exporter, VideoCodec, available_codecs,
    can_encode_audio, can_encode_video, forget_failed_trials, is_software_av1, save_still,
    tried_video,
};
pub use loudness::{Balance, Evened, Leveler, balance, even_loudness, loudness, meme_volume};
pub use memory::give_memory_back;
pub use mixer::AudioMixer;
pub use part_file::PartFile;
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
