//! Shared A*, lattice-sampling, string-pulling, and waypoint post-processing primitives used by
//! [`super::indoor_path`] and [`super::outdoor_path`].

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::Hash;

use holtburger_common::position::WorldPosition;

/// Maximum waypoint count returned by geometric pathfinders and accepted by `FollowPath`.
pub const MAX_PATH_WAYPOINTS: usize = 128;

/// Four cardinal 2D lattice step deltas (`+X`, `-X`, `+Y`, `-Y`).
pub(super) const CARDINALS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
/// Four diagonal 2D lattice step deltas.
pub(super) const DIAGONALS: [(i32, i32); 4] = [(1, 1), (1, -1), (-1, 1), (-1, -1)];

/// Min-heap priority queue entry ordered by `(f_cost, g_cost, key)` for deterministic tie-breaking.
#[derive(Debug, Clone, Copy)]
pub(super) struct OpenEntry<K> {
    pub(super) f_cost: f32,
    pub(super) g_cost: f32,
    pub(super) key: K,
}

impl<K: Eq> PartialEq for OpenEntry<K> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.f_cost.to_bits() == other.f_cost.to_bits()
            && self.g_cost.to_bits() == other.g_cost.to_bits()
    }
}

impl<K: Eq> Eq for OpenEntry<K> {}

impl<K: Ord> Ord for OpenEntry<K> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_cost
            .total_cmp(&self.f_cost)
            .then_with(|| other.g_cost.total_cmp(&self.g_cost))
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl<K: Ord> PartialOrd for OpenEntry<K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Mutable A* search frontier, closed set, and predecessor table shared by lattice solvers.
pub(super) struct AstarState<K, N, E> {
    pub(super) open: BinaryHeap<OpenEntry<K>>,
    pub(super) g_scores: HashMap<K, f32>,
    pub(super) came_from: HashMap<K, (K, E)>,
    pub(super) nodes_by_key: HashMap<K, N>,
    pub(super) closed: HashSet<K>,
    pub(super) touched_door: bool,
}

impl<K: Copy + Eq + Hash + Ord, N: Copy, E: Copy> AstarState<K, N, E> {
    pub(super) fn new(start_key: K, start_node: N, initial_f: f32) -> Self {
        Self::new_multi([(start_key, start_node, initial_f)])
    }

    /// Initializes an A* frontier with one or more zero-cost root nodes (used for multi-goal
    /// backward seeding when `arrival_radius > 0.0`).
    pub(super) fn new_multi(seeds: impl IntoIterator<Item = (K, N, f32)>) -> Self {
        let mut g_scores = HashMap::new();
        let mut nodes_by_key = HashMap::new();
        let mut open = BinaryHeap::new();
        for (key, node, initial_f) in seeds {
            if g_scores.contains_key(&key) {
                continue;
            }
            g_scores.insert(key, 0.0);
            nodes_by_key.insert(key, node);
            open.push(OpenEntry {
                f_cost: initial_f,
                g_cost: 0.0,
                key,
            });
        }
        Self {
            open,
            g_scores,
            came_from: HashMap::new(),
            nodes_by_key,
            closed: HashSet::new(),
            touched_door: false,
        }
    }

    pub(super) fn pop_next_unclosed(&mut self) -> Option<OpenEntry<K>> {
        while let Some(entry) = self.open.pop() {
            if self.closed.insert(entry.key) {
                return Some(entry);
            }
        }
        None
    }

    pub(super) fn peek_next_unclosed_f(&mut self) -> Option<f32> {
        while let Some(entry) = self.open.peek() {
            if self.closed.contains(&entry.key) {
                self.open.pop();
            } else {
                return Some(entry.f_cost);
            }
        }
        None
    }

    pub(super) fn reconstruct_path<S>(
        &self,
        goal_key: K,
        mut build_step: impl FnMut(N, Option<E>) -> S,
    ) -> Vec<S> {
        let mut path = Vec::new();
        let mut cur = goal_key;
        while let Some(&(prev, edge)) = self.came_from.get(&cur) {
            path.push(build_step(self.nodes_by_key[&cur], Some(edge)));
            cur = prev;
        }
        path.push(build_step(self.nodes_by_key[&cur], None));
        path.reverse();
        path
    }
}

/// Expands the four cardinal neighbors first, then admits diagonal steps only when both flanking
/// cardinal directions succeeded (corner-cutting prevention).
pub(super) fn expand_8_connected(mut expand: impl FnMut((i32, i32)) -> bool) {
    let mut cardinal_ok = [false; 4];
    for (idx, &delta) in CARDINALS.iter().enumerate() {
        if expand(delta) {
            cardinal_ok[idx] = true;
        }
    }
    for &(dx, dy) in &DIAGONALS {
        let x_idx = if dx > 0 { 0 } else { 1 };
        let y_idx = if dy > 0 { 2 } else { 3 };
        if cardinal_ok[x_idx] && cardinal_ok[y_idx] {
            let _ = expand((dx, dy));
        }
    }
}

/// Yields all integer `(dx, dy)` offsets on the Chebyshev square ring `max(|dx|, |dy|) == ring`.
pub(super) fn chebyshev_ring(ring: i32) -> impl Iterator<Item = (i32, i32)> {
    (-ring..=ring).flat_map(move |dy| {
        (-ring..=ring)
            .filter(move |&dx| dx.abs().max(dy.abs()) == ring)
            .map(move |dx| (dx, dy))
    })
}

/// Greedy string-pulling over `0..len` using exponential probing + binary search in `O(log L)`
/// visibility checks per emitted anchor, bounded by `max_lookahead` steps per chord.
pub(super) fn string_pull_indices(
    len: usize,
    max_lookahead: usize,
    mut is_direct: impl FnMut(usize, usize) -> bool,
) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let mut out = vec![0];
    let mut anchor = 0usize;
    while anchor + 1 < len {
        let max_idx = (anchor + max_lookahead).min(len - 1);
        let mut lo = anchor + 1;
        let mut hi = max_idx;
        let mut step = 1usize;
        while anchor + step < max_idx {
            let probe = (anchor + step * 2).min(max_idx);
            if is_direct(anchor, probe) {
                lo = probe;
                step *= 2;
                if probe == max_idx {
                    hi = max_idx;
                    break;
                }
            } else {
                hi = probe;
                break;
            }
        }
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if is_direct(anchor, mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let farthest = if hi > lo && hi <= max_idx && is_direct(anchor, hi) {
            hi
        } else {
            lo
        };
        out.push(farthest);
        anchor = farthest;
    }
    out
}

/// Total 3D polyline distance from `from` through `waypoints` in order.
pub(super) fn polyline_distance_from(from: WorldPosition, waypoints: &[WorldPosition]) -> f32 {
    let Some(first) = waypoints.first() else {
        return 0.0;
    };
    let mut total = from.distance_to(first);
    for pair in waypoints.windows(2) {
        total += pair[0].distance_to(&pair[1]);
    }
    total
}

/// Subsamples `waypoints` down to at most [`MAX_PATH_WAYPOINTS`] while preserving the first and
/// last waypoints, every index in `mandatory_pair_starts`, and its immediate successor (e.g.
/// pre-drop lip and post-drop landing pairs). Returns `(waypoints, remapped_mandatory_starts)`.
pub(super) fn downsample_waypoints(
    waypoints: &[WorldPosition],
    mandatory_pair_starts: &[usize],
) -> (Vec<WorldPosition>, Vec<usize>) {
    if waypoints.len() <= MAX_PATH_WAYPOINTS {
        return (waypoints.to_vec(), mandatory_pair_starts.to_vec());
    }
    let mandatory_set: HashSet<usize> = mandatory_pair_starts.iter().copied().collect();
    let is_mandatory = |idx: usize, last: usize| {
        idx == 0
            || idx == last
            || mandatory_set.contains(&idx)
            || (idx > 0 && mandatory_set.contains(&(idx - 1)))
    };

    let last = waypoints.len() - 1;
    let stride = (waypoints.len() as f32) / (MAX_PATH_WAYPOINTS as f32);
    let mut keep_indices: Vec<usize> = Vec::with_capacity(MAX_PATH_WAYPOINTS);
    for i in 0..waypoints.len() {
        if is_mandatory(i, last) || ((i as f32) % stride) < 1.0 {
            keep_indices.push(i);
        }
    }
    while keep_indices.len() > MAX_PATH_WAYPOINTS {
        // Remove the removable interior waypoint with the smallest combined adjacent segment
        // length so thinning spreads evenly across the route rather than collapsing the start.
        let best_drop = (1..keep_indices.len() - 1)
            .filter(|&k| !is_mandatory(keep_indices[k], last))
            .min_by(|&a, &b| {
                let span = |k: usize| {
                    waypoints[keep_indices[k - 1]].distance_to(&waypoints[keep_indices[k]])
                        + waypoints[keep_indices[k]].distance_to(&waypoints[keep_indices[k + 1]])
                };
                span(a).total_cmp(&span(b)).then_with(|| a.cmp(&b))
            });
        if let Some(pos) = best_drop {
            keep_indices.remove(pos);
        } else {
            break;
        }
    }

    let mut new_waypoints = Vec::with_capacity(keep_indices.len());
    let mut remapped_starts = Vec::new();
    for (new_idx, &old_idx) in keep_indices.iter().enumerate() {
        new_waypoints.push(waypoints[old_idx]);
        if mandatory_set.contains(&old_idx) {
            remapped_starts.push(new_idx);
        }
    }
    (new_waypoints, remapped_starts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::{Guid, Quaternion, Vector3};

    #[test]
    fn open_entry_eq_matches_ord_for_distinct_g_cost() {
        let a = OpenEntry {
            f_cost: 10.0,
            g_cost: 4.0,
            key: (1i32, 2i32),
        };
        let b = OpenEntry {
            f_cost: 10.0,
            g_cost: 6.0,
            key: (1i32, 2i32),
        };
        assert_ne!(a, b);
        assert_ne!(a.cmp(&b), Ordering::Equal);
    }

    #[test]
    fn downsample_waypoints_overflow_trims_shortest_interior_span() {
        let mut waypoints = Vec::with_capacity(MAX_PATH_WAYPOINTS + 2);
        // Tight cluster near the start, wide spacing across the rest, so removing the shortest
        // interior span keeps the start cluster thinned without losing mandatory pairs or ends.
        for i in 0..(MAX_PATH_WAYPOINTS + 2) {
            let x = if i < 6 {
                i as f32 * 0.1
            } else {
                i as f32 * 5.0
            };
            waypoints.push(WorldPosition {
                landblock_id: Guid(0x5050_0100),
                coords: Vector3::new(x, 0.0, 0.0),
                rotation: Quaternion::identity(),
            });
        }
        let mandatory = vec![10];
        let (downsampled, remapped) = downsample_waypoints(&waypoints, &mandatory);
        assert_eq!(downsampled.len(), MAX_PATH_WAYPOINTS);
        assert_eq!(downsampled.first(), waypoints.first());
        assert_eq!(downsampled.last(), waypoints.last());
        assert_eq!(remapped.len(), 1);
        assert_eq!(downsampled[remapped[0]], waypoints[10]);
        assert_eq!(downsampled[remapped[0] + 1], waypoints[11]);
    }
}
