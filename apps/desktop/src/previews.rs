use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext, Context, RenderImage};

use crate::files::{self, Preview};

const MAX_LOADING: usize = 4;
const MAX_KEPT: usize = 160;

/// Covers and lengths of the files on screen, read in the background.
#[derive(Default)]
pub struct Previews {
    /// `None` while the file is being read.
    kept: HashMap<(PathBuf, i64), Option<Arc<Preview>>>,
    loading: usize,
}

impl Previews {
    /// Asks for what is not there yet. The entity notifies when it arrives.
    pub fn get(&mut self, path: &Path, ticks: i64, cx: &mut Context<Self>) -> Option<Arc<Preview>> {
        let key = (path.to_owned(), ticks);
        if let Some(preview) = self.kept.get(&key) {
            return preview.clone();
        }
        // The rest is asked for again when one of the running reads is done.
        if self.loading == MAX_LOADING {
            return None;
        }

        if self.kept.len() >= MAX_KEPT {
            self.forget_read(cx);
        }
        self.kept.insert(key.clone(), None);
        self.loading += 1;
        cx.spawn(async move |previews, cx| {
            let (path, ticks) = key.clone();
            let preview = cx
                .background_spawn(async move { files::preview(&path, ticks) })
                .await;
            let _ = previews.update(cx, |previews, cx| {
                previews.loading -= 1;
                previews.kept.insert(key, Some(Arc::new(preview)));
                cx.notify();
            });
        })
        .detach();

        None
    }

    fn forget_read(&mut self, cx: &mut Context<Self>) {
        let dropped: Vec<Arc<RenderImage>> = self
            .kept
            .values()
            .filter_map(|preview| preview.as_ref()?.picture.clone())
            .collect();
        self.kept.retain(|_, preview| preview.is_none());
        for picture in dropped {
            cx.drop_image(picture, None);
        }
    }
}
