use serde::{Deserialize, Serialize};

/// Timeline positions are whole frames at this rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl FrameRate {
    pub const THIRTY: Self = Self {
        numerator: 30,
        denominator: 1,
    };
    pub const SIXTY: Self = Self {
        numerator: 60,
        denominator: 1,
    };

    pub fn frames_to_micros(self, frames: i64) -> i64 {
        scale(
            frames,
            1_000_000 * i64::from(self.denominator),
            i64::from(self.numerator),
        )
    }

    pub fn micros_to_frames(self, micros: i64) -> i64 {
        scale(
            micros,
            i64::from(self.numerator),
            1_000_000 * i64::from(self.denominator),
        )
    }

    pub fn nearest_frame(self, micros: i64) -> i64 {
        let half_frame = self.frames_to_micros(1) / 2;
        self.micros_to_frames(micros + half_frame)
    }
}

/// The length of one source tick in seconds, as a fraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeBase {
    pub numerator: u32,
    pub denominator: u32,
}

impl TimeBase {
    pub const MICROS: Self = Self {
        numerator: 1,
        denominator: 1_000_000,
    };

    pub fn ticks_to_micros(self, ticks: i64) -> i64 {
        scale(
            ticks,
            1_000_000 * i64::from(self.numerator),
            i64::from(self.denominator),
        )
    }

    /// The frames that hold all of `ticks`: a part of a frame takes a whole one.
    pub fn frames_covering(self, ticks: i64, frame_rate: FrameRate) -> i64 {
        let numerator =
            i128::from(ticks) * i128::from(self.numerator) * i128::from(frame_rate.numerator);
        let denominator = i128::from(self.denominator) * i128::from(frame_rate.denominator);

        (numerator + denominator - 1).div_euclid(denominator) as i64
    }

    /// The length of `frames` played at `speed_percent`, to the nearest tick: a file rounds its
    /// time stamps that way, so rounding down would show the frame before.
    pub fn ticks_of_frames(self, frames: i64, frame_rate: FrameRate, speed_percent: u32) -> i64 {
        let numerator = i128::from(frames)
            * i128::from(frame_rate.denominator)
            * i128::from(speed_percent)
            * i128::from(self.denominator);
        let denominator = i128::from(frame_rate.numerator) * 100 * i128::from(self.numerator);

        (2 * numerator + denominator).div_euclid(2 * denominator) as i64
    }

    /// How far short of a time stamp a position may fall and still mean that picture: a split
    /// rounds twice. Nothing where a tick is too coarse to be a rounding error.
    pub fn slack(self) -> i64 {
        i64::from(u64::from(self.denominator) >= 1000 * u64::from(self.numerator))
    }

    pub fn micros_to_ticks(self, micros: i64) -> i64 {
        scale(
            micros,
            i64::from(self.denominator),
            1_000_000 * i64::from(self.numerator),
        )
    }
}

/// `value * numerator / denominator`, rounded down, without overflow in the middle.
fn scale(value: i64, numerator: i64, denominator: i64) -> i64 {
    let scaled = i128::from(value) * i128::from(numerator);
    scaled.div_euclid(i128::from(denominator)) as i64
}
