//! Streaming construction and the canonical, content-addressed segment header.

mod build;
mod header;
mod stream;

pub use build::{SegmentBuilder, SegmentScratch};
pub use header::{PageEntry, Segment};
pub use stream::ElementAppender;

use std::sync::Arc;

use crate::Layer;

#[derive(Clone, Default)]
pub(crate) struct Tables {
    pub(crate) layers: Vec<Layer>,
    pub(crate) names: Vec<Arc<[u8]>>,
    pub(crate) strings: Vec<Arc<[u8]>>,
}
