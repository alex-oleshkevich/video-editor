use anyhow::Result;
use editor_media::Matting;

/// Loads the model. It takes seconds, so the job calls it on its own thread.
pub type OpenModel = fn() -> Result<Box<dyn Matting + Send>>;

/// `None` while the build has no cut-out model.
pub fn model() -> Option<OpenModel> {
    None
}
