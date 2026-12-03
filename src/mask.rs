use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use serde_json::{Map, Value};

/// What a payload is replaced with when the mask panics, as the official SDKs replace it.
const FALLBACK: &str = "<fully masked due to failed mask function>";

/// The function set with [`LangfuseServiceProvider::mask`](crate::LangfuseServiceProvider::mask)
/// that rewrites payloads before they're exported, if any.
#[derive(Clone, Default)]
pub(crate) struct Mask(Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>);

impl Mask {
    pub(crate) fn new(mask: impl Fn(Value) -> Value + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(mask)))
    }

    /// `payload` as the mask rewrites it, or the fallback when the mask panics, so a broken mask
    /// never exports the original.
    pub(crate) fn apply(&self, payload: Value) -> Value {
        let Some(mask) = &self.0 else {
            return payload;
        };

        panic::catch_unwind(AssertUnwindSafe(|| mask(payload))).unwrap_or_else(|_| {
            tracing::warn!(target: "langfuse", "the mask function panicked, so the whole payload is masked");
            Value::String(FALLBACK.to_owned())
        })
    }

    /// `metadata` as the mask rewrites it, kept an object for Langfuse's metadata fields: anything
    /// else the mask returns, such as the fallback, is kept under `masked`.
    pub(crate) fn apply_to_metadata(&self, metadata: Map<String, Value>) -> Map<String, Value> {
        match self.apply(Value::Object(metadata)) {
            Value::Object(metadata) => metadata,
            masked => Map::from_iter([("masked".to_owned(), masked)]),
        }
    }
}

impl fmt::Debug for Mask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "Mask(..)" } else { "Mask(None)" })
    }
}
