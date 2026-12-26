mod analysis;
mod audio;
mod decoder;
mod export;
mod loudness;
mod mixer;
mod part_file;
mod picture;
mod probe;
mod raw;
mod sound_of;
mod swoosh;

pub use analysis::{
    Analysis, Beats, LOCAL_MODELS, Model, PictureMeasures, Scene, SoundMeasures, Span,
    SpeechOptions, Transcript, Word, analyze, auto_color, download, fillers, matched_color,
    measure_picture, pauses, repeats, speech_runs_here,
};
pub use audio::{PEAKS_PER_SECOND, SAMPLE_RATE, waveform};
pub use decoder::Decoder;
pub use export::{
    AudioCodec, Content, ExportSettings, Exporter, VideoCodec, available_codecs, can_encode_audio,
    can_encode_video, save_still, tried_video,
};
pub use loudness::Leveler;
pub use mixer::AudioMixer;
pub use part_file::PartFile;
pub use picture::{Thumbnail, thumbnails};
pub use probe::{ProbedMedia, probe};
pub use sound_of::with_sound_of;

// The app decodes and mixes on background threads.
const _: () = {
    const fn can_move_between_threads<T: Send>() {}
    can_move_between_threads::<Decoder>();
    can_move_between_threads::<AudioMixer>();
    can_move_between_threads::<Exporter>();
};
