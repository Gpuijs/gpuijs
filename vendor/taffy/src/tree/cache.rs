//! A cache for storing the results of layout computation
use crate::geometry::Size;
use crate::style::AvailableSpace;
use crate::tree::{LayoutOutput, RunMode};

/// The number of cache entries for each node in the tree
// gpuijs patch: entries are kept per input, not one per kind of input: a node sized at several
// definite sizes (each cell of a table, a block's children as its width is tried) otherwise
// recomputes each one, and those under it multiply that (Bruno's query table took ~60k node
// computations for 600 nodes).
const CACHE_SIZE: usize = 16;

std::thread_local! {
    /// gpuijs patch: how many layouts on this thread's stack only want sizes (see [`measuring_if`]).
    static MEASURING: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

/// gpuijs patch: runs `f`, whose child layouts only give sizes when `measuring` (a block sized
/// for its parent lays its children out to find its height). Their final layouts may then come
/// from any earlier layout at the same inputs: where that leaves their own children doesn't
/// matter, and the final pass lays them out again unless the latest layout matches.
pub(crate) fn measuring_if<R>(measuring: bool, f: impl FnOnce() -> R) -> R {
    if !measuring {
        return f();
    }
    MEASURING.with(|m| m.set(m.get() + 1));
    let result = f();
    MEASURING.with(|m| m.set(m.get() - 1));
    result
}

fn measuring() -> bool {
    MEASURING.with(|m| m.get() > 0)
}

/// Cached intermediate layout results
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub(crate) struct CacheEntry<T> {
    /// The initial cached size of the node itself
    known_dimensions: Size<Option<f32>>,
    /// The initial cached size of the parent's node
    available_space: Size<AvailableSpace>,
    /// The cached size and baselines of the item
    content: T,
}

impl<T: Copy> CacheEntry<T> {
    fn matches(&self, known_dimensions: Size<Option<f32>>, available_space: Size<AvailableSpace>) -> bool {
        known_dimensions == self.known_dimensions
            && (known_dimensions.width.is_some() || self.available_space.width.is_roughly_equal(available_space.width))
            && (known_dimensions.height.is_some()
                || self.available_space.height.is_roughly_equal(available_space.height))
    }
}

/// A cache for caching the results of a sizing a Grid Item or Flexbox Item
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Cache {
    /// The cache entry for the node's latest final layout, which its children's layouts are from
    final_layout_entry: Option<CacheEntry<LayoutOutput>>,
    /// Earlier final layouts, for layouts that only want sizes
    sized_layout_entries: [Option<CacheEntry<LayoutOutput>>; CACHE_SIZE],
    /// The cache entries for the node's preliminary size measurements
    measure_entries: [Option<CacheEntry<Size<f32>>>; CACHE_SIZE],
    /// Where the next new entry of each list goes, replacing the oldest
    next: (u8, u8),
    /// Tracks if all cache entries are empty
    is_empty: bool,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

/// Stores `entry` over one at the same inputs, else over the oldest.
fn insert<T: Copy>(entries: &mut [Option<CacheEntry<T>>; CACHE_SIZE], next: &mut u8, entry: CacheEntry<T>) {
    let same = |e: &Option<CacheEntry<T>>| {
        e.is_some_and(|e| e.known_dimensions == entry.known_dimensions && e.available_space == entry.available_space)
    };
    let slot = entries.iter().position(same).unwrap_or_else(|| {
        let slot = *next as usize;
        *next = ((slot + 1) % CACHE_SIZE) as u8;
        slot
    });
    entries[slot] = Some(entry);
}

impl Cache {
    /// Create a new empty cache
    pub const fn new() -> Self {
        Self {
            final_layout_entry: None,
            sized_layout_entries: [None; CACHE_SIZE],
            measure_entries: [None; CACHE_SIZE],
            next: (0, 0),
            is_empty: true,
        }
    }

    /// Try to retrieve a cached result from the cache
    #[inline]
    pub fn get(
        &self,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
    ) -> Option<LayoutOutput> {
        match run_mode {
            RunMode::PerformLayout => self
                .final_layout_entry
                .filter(|entry| entry.matches(known_dimensions, available_space))
                .or_else(|| {
                    measuring()
                        .then(|| self.sized_layout_entries.iter().flatten().find(|e| e.matches(known_dimensions, available_space)))
                        .flatten()
                        .copied()
                })
                .map(|e| e.content),
            RunMode::ComputeSize => {
                for entry in self.measure_entries.iter().flatten() {
                    let cached_size = entry.content;

                    if (known_dimensions.width == entry.known_dimensions.width
                        || known_dimensions.width == Some(cached_size.width))
                        && (known_dimensions.height == entry.known_dimensions.height
                            || known_dimensions.height == Some(cached_size.height))
                        && (known_dimensions.width.is_some()
                            || entry.available_space.width.is_roughly_equal(available_space.width))
                        && (known_dimensions.height.is_some()
                            || entry.available_space.height.is_roughly_equal(available_space.height))
                    {
                        return Some(LayoutOutput::from_outer_size(cached_size));
                    }
                }

                None
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    /// Store a computed size in the cache
    pub fn store(
        &mut self,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
        layout_output: LayoutOutput,
    ) {
        match run_mode {
            RunMode::PerformLayout => {
                self.is_empty = false;
                let entry = CacheEntry { known_dimensions, available_space, content: layout_output };
                insert(&mut self.sized_layout_entries, &mut self.next.0, entry);
                // Laid out only for its size, its children may be left from other layouts.
                self.final_layout_entry = (!measuring()).then_some(entry);
            }
            RunMode::ComputeSize => {
                self.is_empty = false;
                // gpuijs patch: measuring a block lays its children out for real at the measured
                // size, so the cached final layout no longer matches their layouts; drop it so the
                // final pass lays them out again (shadcn Recent Sales rows wrapping in a grid).
                self.final_layout_entry = None;
                let entry = CacheEntry { known_dimensions, available_space, content: layout_output.size };
                insert(&mut self.measure_entries, &mut self.next.1, entry);
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    /// Clear all cache entries and reports clear operation outcome ([`ClearState`])
    pub fn clear(&mut self) -> ClearState {
        if self.is_empty {
            return ClearState::AlreadyEmpty;
        }
        *self = Self::new();
        ClearState::Cleared
    }

    /// Returns true if all cache entries are None, else false
    pub fn is_empty(&self) -> bool {
        self.final_layout_entry.is_none()
            && !self.sized_layout_entries.iter().any(|entry| entry.is_some())
            && !self.measure_entries.iter().any(|entry| entry.is_some())
    }
}

/// Clear operation outcome. See [`Cache::clear`]
pub enum ClearState {
    /// Cleared some values
    Cleared,
    /// Everything was already cleared
    AlreadyEmpty,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width(w: f32) -> Size<AvailableSpace> {
        Size { width: AvailableSpace::Definite(w), height: AvailableSpace::MaxContent }
    }
    fn sized(w: f32) -> LayoutOutput {
        LayoutOutput::from_outer_size(Size { width: w, height: 10.0 })
    }

    #[test]
    fn keeps_a_measurement_per_definite_size() {
        let mut cache = Cache::new();
        for w in [100.0, 200.0, 300.0] {
            cache.store(Size::NONE, width(w), RunMode::ComputeSize, sized(w));
        }
        for w in [100.0, 200.0, 300.0] {
            assert_eq!(cache.get(Size::NONE, width(w), RunMode::ComputeSize).map(|o| o.size.width), Some(w));
        }
    }

    #[test]
    fn earlier_final_layouts_only_answer_while_measuring() {
        let mut cache = Cache::new();
        cache.store(Size::NONE, width(100.0), RunMode::PerformLayout, sized(100.0));
        cache.store(Size::NONE, width(200.0), RunMode::PerformLayout, sized(200.0));
        // The latest layout is where its children are; an earlier one would leave them misplaced.
        assert!(cache.get(Size::NONE, width(200.0), RunMode::PerformLayout).is_some());
        assert!(cache.get(Size::NONE, width(100.0), RunMode::PerformLayout).is_none());
        let measured = measuring_if(true, || cache.get(Size::NONE, width(100.0), RunMode::PerformLayout));
        assert_eq!(measured.map(|o| o.size.width), Some(100.0));
        // One laid out for its size alone isn't the latest final layout either.
        measuring_if(true, || cache.store(Size::NONE, width(300.0), RunMode::PerformLayout, sized(300.0)));
        assert!(cache.get(Size::NONE, width(200.0), RunMode::PerformLayout).is_none());
        assert!(cache.get(Size::NONE, width(300.0), RunMode::PerformLayout).is_none());
    }
}
