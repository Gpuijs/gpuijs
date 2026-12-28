//! Hash collections with a fast hasher, beside the standard ones.
pub use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
pub use std::collections::*;

pub type HashMap<K, V> = FxHashMap<K, V>;
pub type HashSet<T> = FxHashSet<T>;
