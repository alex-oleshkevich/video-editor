//! Cutting a person out of a picture: the masks, where they are kept and how they are filled.

mod cache;
mod job;
mod motion;

pub use cache::MaskCache;
pub use job::{CutOutProgress, Matting, UsedRange, make_masks};
pub use motion::MASK_SIDE;
use motion::{Guide, between, refined};
