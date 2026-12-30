use anyhow::{Context, Result, ensure};

/// Red, green and blue shares of a BT.709 sample in the limited range, in parts of `1 << SHIFT`.
const LUMA_SHARES: [i32; 3] = [11966, 40254, 4064];
const BLUE_SHARES: [i32; 3] = [-6596, -22189, 28785];
const RED_SHARES: [i32; 3] = [28784, -26145, -2639];
const LUMA_ZERO: i32 = 16;
const CHROMA_ZERO: i32 = 128;
const SHIFT: u32 = 16;

/// The brightness plane as a phone decoder gives it: rows can be longer than the picture.
pub struct Luma<'a> {
    pub bytes: &'a [u8],
    pub row_stride: usize,
}

/// One color plane at half the size. Its samples can lie apart, with the other plane between them.
pub struct Chroma<'a> {
    pub bytes: &'a [u8],
    pub row_stride: usize,
    pub pixel_stride: usize,
}

/// The planes of a decoded picture without their gaps, as the compositor takes them: brightness,
/// then both colors by turns.
pub fn pack_nv12(
    luma: &Luma,
    [blue, red]: [&Chroma; 2],
    width: usize,
    height: usize,
) -> Result<(Vec<u8>, Vec<u8>)> {
    ensure!(
        luma.row_stride >= width,
        "a row is shorter than the picture"
    );
    let mut packed_luma = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = row * luma.row_stride;
        let samples = luma.bytes.get(start..start + width);
        packed_luma.extend_from_slice(samples.context("the brightness plane is too short")?);
    }

    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let mut packed_chroma = Vec::with_capacity(chroma_width * chroma_height * 2);
    for row in 0..chroma_height {
        let blue = chroma_row(blue, row, chroma_width)?;
        let red = chroma_row(red, row, chroma_width)?;
        packed_chroma.extend(blue.zip(red).flat_map(|(&blue, &red)| [blue, red]));
    }

    Ok((packed_luma, packed_chroma))
}

/// Puts one plane into a buffer of the phone's encoder, where rows and samples can lie apart.
/// `samples` has a sample of the plane at every `step`, without gaps between its rows.
pub fn unpack_plane(
    samples: &[u8],
    step: usize,
    width: usize,
    into: &mut [u8],
    row_stride: usize,
    pixel_stride: usize,
) -> Result<()> {
    ensure!(pixel_stride > 0 && width > 0, "an empty plane");
    for (row, samples) in samples.chunks(width * step).enumerate() {
        let start = row * row_stride;
        // The last row ends at its last sample, without the rest of the stride.
        let end = start + (width - 1) * pixel_stride + 1;
        let targets = into.get_mut(start..end);
        let targets = targets.context("a plane of the encoder is too short")?;
        if step == 1 && pixel_stride == 1 {
            targets.copy_from_slice(samples);
            continue;
        }
        let targets = targets.iter_mut().step_by(pixel_stride);
        for (target, sample) in targets.zip(samples.iter().step_by(step)) {
            *target = *sample;
        }
    }

    Ok(())
}

/// A photo as the BT.709 planes of a video picture. Its transparency is lost.
pub fn rgba_as_nv12(pixels: &[u8], width: usize, height: usize) -> Result<(Vec<u8>, Vec<u8>)> {
    let pixels = pixels.as_chunks::<4>().0;
    ensure!(
        width > 0 && pixels.len() == width * height,
        "the photo has another size"
    );
    let luma = pixels
        .iter()
        .map(|&[red, green, blue, _]| sample([red, green, blue], LUMA_SHARES, LUMA_ZERO))
        .collect();

    let mut chroma = Vec::with_capacity(width.div_ceil(2) * height.div_ceil(2) * 2);
    for rows in pixels.chunks(2 * width) {
        let (upper, lower) = rows.split_at(width);
        // The last row of an odd height has none below it.
        let lower = if lower.is_empty() { upper } else { lower };
        for (upper, lower) in upper.chunks(2).zip(lower.chunks(2)) {
            let color = mean(upper, lower);
            chroma.push(sample(color, BLUE_SHARES, CHROMA_ZERO));
            chroma.push(sample(color, RED_SHARES, CHROMA_ZERO));
        }
    }

    Ok((luma, chroma))
}

fn mean(upper: &[[u8; 4]], lower: &[[u8; 4]]) -> [u8; 3] {
    let count = (upper.len() + lower.len()) as u32;
    let pixels = || upper.iter().chain(lower);

    [0, 1, 2].map(|channel| {
        let sum: u32 = pixels().map(|pixel| u32::from(pixel[channel])).sum();
        ((sum + count / 2) / count) as u8
    })
}

fn sample(color: [u8; 3], shares: [i32; 3], zero: i32) -> u8 {
    let sum: i32 = color
        .into_iter()
        .zip(shares)
        .map(|(channel, share)| i32::from(channel) * share)
        .sum();

    (zero + ((sum + (1 << (SHIFT - 1))) >> SHIFT)) as u8
}

fn chroma_row<'a>(
    plane: &Chroma<'a>,
    row: usize,
    width: usize,
) -> Result<impl Iterator<Item = &'a u8> + use<'a>> {
    ensure!(plane.pixel_stride > 0 && width > 0, "an empty color plane");
    let start = row * plane.row_stride;
    // The last row ends at its last sample, without the rest of the stride.
    let end = start + (width - 1) * plane.pixel_stride + 1;
    let samples = plane.bytes.get(start..end);

    Ok(samples
        .context("a color plane is too short")?
        .iter()
        .step_by(plane.pixel_stride))
}
