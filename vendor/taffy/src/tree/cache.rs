//! A cache for storing the results of layout computation
use crate::geometry::Size;
#[cfg(test)]
use crate::style::AvailableSpace;
use crate::tree::{LayoutInput, LayoutOutput, RunMode};
use crate::util::sys::Vec;

/// The number of cache entries for each node in the tree
// gpuijs patch: entries are kept per input, not one per kind of input: a node sized at several
// definite sizes (each cell of a table, a block's children as its width is tried) otherwise
// recomputes each one, and those under it multiply that (Bruno's query table took ~60k node
// computations for 600 nodes). The lists grow as needed; boxes deep in Bruno's editors are asked
// for up to about 30 sizes, and with 16 they were computed over and over.
const CACHE_SIZE: usize = 32;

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
    /// gpuijs patch: all it was computed from, to compute it again (see `TaffyTree::settle`)
    pub(crate) input: LayoutInput,
    /// gpuijs patch: whether only sizes were wanted then (see [`measuring_if`])
    pub(crate) measuring: bool,
    /// The cached size and baselines of the item
    pub(crate) content: T,
}

/// gpuijs patch: whether two layouts of a node were asked for on the same terms, beside the sizes
/// given: percentages are of the parent's size, and it may be asked without its own size or with
/// margins kept in. A node kept from an earlier pass otherwise answers for another case.
fn same_terms(a: &LayoutInput, b: &LayoutInput) -> bool {
    a.parent_size == b.parent_size
        && a.sizing_mode == b.sizing_mode
        && a.vertical_margins_are_collapsible == b.vertical_margins_are_collapsible
}

impl<T: Copy> CacheEntry<T> {
    fn matches(&self, input: &LayoutInput) -> bool {
        let (had, known) = (&self.input, input.known_dimensions);
        known == had.known_dimensions
            && same_terms(input, had)
            && (known.width.is_some() || had.available_space.width.is_roughly_equal(input.available_space.width))
            && (known.height.is_some() || had.available_space.height.is_roughly_equal(input.available_space.height))
    }
}

/// A cache for caching the results of a sizing a Grid Item or Flexbox Item
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Cache {
    /// The cache entry for the node's latest final layout, which its children's layouts are from
    pub(crate) final_layout_entry: Option<CacheEntry<LayoutOutput>>,
    /// Final layouts so far, for layouts that only want sizes
    pub(crate) sized_layout_entries: Vec<CacheEntry<LayoutOutput>>,
    /// The cache entries for the node's preliminary size measurements
    pub(crate) measure_entries: Vec<CacheEntry<Size<f32>>>,
    /// Where the next new entry of each list goes once it is full, replacing the oldest
    next: (u8, u8),
    /// gpuijs patch: an entry was replaced, so the parent may have used one no longer here
    pub(crate) lost: bool,
    /// Tracks if all cache entries are empty
    is_empty: bool,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

/// Stores `entry` over one at the same inputs, else over the oldest once there are `CACHE_SIZE`.
/// Whether one that said something else is lost.
fn insert<T: Copy + PartialEq>(entries: &mut Vec<CacheEntry<T>>, next: &mut u8, entry: CacheEntry<T>) -> bool {
    let same = |e: &CacheEntry<T>| {
        e.input.known_dimensions == entry.input.known_dimensions
            && e.input.available_space == entry.input.available_space
            && same_terms(&e.input, &entry.input)
    };
    let slot = match entries.iter().position(same) {
        Some(slot) => slot,
        None if entries.len() < CACHE_SIZE => {
            entries.push(entry);
            return false;
        }
        None => {
            let slot = *next as usize;
            *next = ((slot + 1) % CACHE_SIZE) as u8;
            slot
        }
    };
    let old = core::mem::replace(&mut entries[slot], entry);
    old.input != entry.input || old.content != entry.content
}

impl Cache {
    /// Create a new empty cache
    pub const fn new() -> Self {
        Self {
            final_layout_entry: None,
            sized_layout_entries: Vec::new(),
            measure_entries: Vec::new(),
            next: (0, 0),
            lost: false,
            is_empty: true,
        }
    }

    /// Try to retrieve a cached result from the cache
    #[inline]
    pub fn get(&self, input: &LayoutInput) -> Option<LayoutOutput> {
        match input.run_mode {
            RunMode::PerformLayout => self
                .final_layout_entry
                .filter(|entry| entry.matches(input))
                .or_else(|| {
                    measuring()
                        .then(|| self.sized_layout_entries.iter().find(|e| e.matches(input)))
                        .flatten()
                        .copied()
                })
                .map(|e| e.content),
            RunMode::ComputeSize => {
                // gpuijs patch: only for the same known sizes. Upstream also answered for a known size
                // equal to one an entry came to, so what was asked first decided the answer.
                self.measure_entries.iter().find(|e| e.matches(input)).map(|e| LayoutOutput::from_outer_size(e.content))
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    /// Store a computed size in the cache
    pub fn store(&mut self, input: LayoutInput, layout_output: LayoutOutput) {
        let measuring = measuring();
        match input.run_mode {
            RunMode::PerformLayout => {
                self.is_empty = false;
                let entry = CacheEntry { input, measuring, content: layout_output };
                self.lost |= insert(&mut self.sized_layout_entries, &mut self.next.0, entry);
                // Laid out only for its size, its children may be left from other layouts.
                self.final_layout_entry = (!measuring).then_some(entry);
            }
            RunMode::ComputeSize => {
                self.is_empty = false;
                // gpuijs patch: measuring a block lays its children out for real at the measured
                // size, so the cached final layout no longer matches their layouts; drop it so the
                // final pass lays them out again (shadcn Recent Sales rows wrapping in a grid).
                self.final_layout_entry = None;
                let entry = CacheEntry { input, measuring, content: layout_output.size };
                self.lost |= insert(&mut self.measure_entries, &mut self.next.1, entry);
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    /// Clear all cache entries and reports clear operation outcome ([`ClearState`])
    pub fn clear(&mut self) -> ClearState {
        if self.is_empty {
            return ClearState::AlreadyEmpty;
        }
        // The lists keep their room: a node laid out again fills them again.
        self.final_layout_entry = None;
        self.sized_layout_entries.clear();
        self.measure_entries.clear();
        (self.next, self.lost, self.is_empty) = ((0, 0), false, true);
        ClearState::Cleared
    }

    /// Returns true if all cache entries are None, else false
    pub fn is_empty(&self) -> bool {
        self.final_layout_entry.is_none()
            && self.sized_layout_entries.is_empty()
            && self.measure_entries.is_empty()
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
    fn input(available_space: Size<AvailableSpace>, run_mode: RunMode) -> LayoutInput {
        LayoutInput { available_space, run_mode, ..LayoutInput::HIDDEN }
    }
    fn sized(w: f32) -> LayoutOutput {
        LayoutOutput::from_outer_size(Size { width: w, height: 10.0 })
    }

    #[test]
    fn keeps_a_measurement_per_definite_size() {
        let mut cache = Cache::new();
        for w in [100.0, 200.0, 300.0] {
            cache.store(input(width(w), RunMode::ComputeSize), sized(w));
        }
        for w in [100.0, 200.0, 300.0] {
            assert_eq!(cache.get(&input(width(w), RunMode::ComputeSize)).map(|o| o.size.width), Some(w));
        }
    }

    #[test]
    fn earlier_final_layouts_only_answer_while_measuring() {
        let mut cache = Cache::new();
        cache.store(input(width(100.0), RunMode::PerformLayout), sized(100.0));
        cache.store(input(width(200.0), RunMode::PerformLayout), sized(200.0));
        // The latest layout is where its children are; an earlier one would leave them misplaced.
        assert!(cache.get(&input(width(200.0), RunMode::PerformLayout)).is_some());
        assert!(cache.get(&input(width(100.0), RunMode::PerformLayout)).is_none());
        let measured = measuring_if(true, || cache.get(&input(width(100.0), RunMode::PerformLayout)));
        assert_eq!(measured.map(|o| o.size.width), Some(100.0));
        // One laid out for its size alone isn't the latest final layout either.
        measuring_if(true, || cache.store(input(width(300.0), RunMode::PerformLayout), sized(300.0)));
        assert!(cache.get(&input(width(200.0), RunMode::PerformLayout)).is_none());
        assert!(cache.get(&input(width(300.0), RunMode::PerformLayout)).is_none());
    }
}
