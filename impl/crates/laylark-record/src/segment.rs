//! Streaming construction and the canonical, content-addressed segment header.

mod build;
mod header;
mod stream;

pub use build::{SealedSlice, SegmentBuilder, SegmentScratch};
pub use header::{PageEntry, Segment};
pub use stream::ElementAppender;

use std::sync::Arc;

use crate::Layer;

/// Pre-populated, validated segment dictionaries for parallel slice encoding.
#[derive(Clone, Default)]
pub struct SegmentTables(pub(crate) Tables);

impl SegmentTables {
    /// Construct validated dictionaries with unique entries in canonical order.
    pub fn new(
        layers: Vec<Layer>,
        names: Vec<Arc<[u8]>>,
        strings: Vec<Arc<[u8]>>,
    ) -> crate::Result<Self> {
        build::validate_unique(&layers)?;
        build::validate_unique(&names)?;
        build::validate_unique(&strings)?;
        Ok(Self(Tables { layers, names, strings }))
    }

    pub fn layers(&self) -> &[Layer] {
        &self.0.layers
    }

    pub fn names(&self) -> &[Arc<[u8]>] {
        &self.0.names
    }

    pub fn strings(&self) -> &[Arc<[u8]>] {
        &self.0.strings
    }

    /// Deterministic BLAKE3 digest of all dictionary entries and their canonical order.
    pub fn digest(&self) -> crate::Hash {
        self.0.digest()
    }
}

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Tables {
    pub(crate) layers: Vec<Layer>,
    pub(crate) names: Vec<Arc<[u8]>>,
    pub(crate) strings: Vec<Arc<[u8]>>,
}

impl Tables {
    pub(crate) fn digest(&self) -> crate::Hash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&(self.layers.len() as u64).to_le_bytes());
        for &Layer(number, ty) in &self.layers {
            hasher.update(&number.to_le_bytes());
            hasher.update(&ty.to_le_bytes());
        }
        hasher.update(&(self.names.len() as u64).to_le_bytes());
        for name in &self.names {
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name);
        }
        hasher.update(&(self.strings.len() as u64).to_le_bytes());
        for string in &self.strings {
            hasher.update(&(string.len() as u64).to_le_bytes());
            hasher.update(string);
        }
        crate::Hash(*hasher.finalize().as_bytes())
    }
}
