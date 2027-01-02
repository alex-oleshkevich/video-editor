use std::path::Path;

use anyhow::Result;

use crate::{SAMPLE_RATE, SoundFile};

pub const PEAKS_PER_SECOND: u32 = 50;
// A day of sound; a file with broken timestamps cannot ask for more.
const MAX_PEAKS: usize = 24 * 3600 * PEAKS_PER_SECOND as usize;

/// The loudest sample in each fiftieth of a second, 0 to 255. It decodes the whole file. Empty
/// for a file without sound.
pub fn waveform<F: SoundFile>(path: &Path) -> Result<Vec<u8>> {
    let Some(mut reader) = F::open(path)? else {
        return Ok(Vec::new());
    };

    let mut bucket = vec![0.0; (SAMPLE_RATE / PEAKS_PER_SECOND) as usize * 2];
    let mut peaks = Vec::new();
    while peaks.len() < MAX_PEAKS {
        let count = reader.read(&mut bucket)?;
        if count == 0 {
            break;
        }

        let peak = bucket[..count * 2]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        peaks.push((peak.min(1.0) * f32::from(u8::MAX)).round() as u8);
    }

    Ok(peaks)
}
