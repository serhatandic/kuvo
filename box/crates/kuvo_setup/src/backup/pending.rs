//! The review of recovered Work Queue items, as the live queue answers it.
use std::path::Path;

use serde_json::Value;

use super::Result;

/// The backup service owns review journals; the live Work Queue owns its writes.
/// Called on a blocking worker, with the backup operation lock held for settlement.
pub trait QueueReview: Send + Sync {
    fn can_keep(&self, item: &Value) -> Result<bool>;
    fn settle(&self, item: Value, recovered: &Path, marker: &str, keep: bool) -> Result<()>;
}
