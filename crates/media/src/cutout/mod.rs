//! Cutting a person out of a picture: the masks, where they are kept and how they are filled.

mod cache;
mod job;
mod motion;

pub use cache::MaskCache;

/// A frame of a cut-out clip was asked for before its mask was made.
#[derive(Debug)]
pub struct CutOutNotReady;

impl std::fmt::Display for CutOutNotReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the cut-out is not ready")
    }
}

impl std::error::Error for CutOutNotReady {}
pub use job::{CutOutProgress, Matting, UsedRange, make_masks};
pub use motion::MASK_SIDE;
use motion::{Guide, between, refined};
