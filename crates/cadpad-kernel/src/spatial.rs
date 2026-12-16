//! Deterministic bounding-volume hierarchy for axis-aligned boxes (G8).
//!
//! The tree is a binary median-split BVH over [`Aabb3`] bounds. Every stored
//! primitive box is expanded by a tolerance before indexing so that
//! numerically touching or nearly touching geometry is retained as a
//! candidate. Builds are fully deterministic: sorting uses centroid
//! coordinates with the primitive index as a total-order tie breaker, and no
//! hash iteration is involved.

use crate::math::{Aabb3, Point3, Transform3};
use crate::tolerance::{CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};

const LEAF_CAPACITY: usize = 4;

/// Default tolerance used to expand primitive bounds before indexing.
pub fn default_spatial_tolerance() -> f64 {
    LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM)
}

/// Statistics collected during a box query or nearest-box search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryStats {
    /// Number of BVH nodes whose bounds were examined.
    pub nodes_visited: usize,
    /// Number of leaves entered.
    pub leaves_visited: usize,
    /// Number of primitive boxes tested against the query.
    pub primitives_tested: usize,
}

/// Statistics collected while enumerating overlapping primitive pairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PairQueryStats {
    /// Number of BVH node tasks examined.
    pub nodes_visited: usize,
    /// Number of primitive pairs tested in leaf nodes.
    pub leaf_pairs_tested: usize,
    /// Number of overlapping pairs returned.
    pub pairs_found: usize,
}

#[derive(Clone, Copy, Debug)]
enum NodeKind {
    Leaf { start: usize, end: usize },
    Internal { left: usize, right: usize },
}

#[derive(Clone, Debug)]
struct Node {
    bounds: Aabb3,
    kind: NodeKind,
}

/// Deterministic binary BVH over expanded axis-aligned boxes.
#[derive(Clone, Debug)]
pub struct Bvh {
    boxes: Vec<Aabb3>,
    expanded: Vec<Aabb3>,
    order: Vec<usize>,
    nodes: Vec<Node>,
    root: Option<usize>,
    tolerance: f64,
}

impl Bvh {
    /// Build a BVH with the crate's default linear/confusion tolerance.
    pub fn build(boxes: &[Aabb3]) -> Self {
        Self::build_with_tolerance(boxes, default_spatial_tolerance())
    }

    /// Build a BVH expanding each primitive box by `tolerance_mm`.
    pub fn build_with_tolerance(boxes: &[Aabb3], tolerance_mm: f64) -> Self {
        let tolerance = if tolerance_mm.is_finite() && tolerance_mm >= 0.0 {
            tolerance_mm
        } else {
            default_spatial_tolerance()
        };
        let expanded: Vec<Aabb3> = boxes
            .iter()
            .map(|bounds| expand_aabb(*bounds, tolerance))
            .collect();
        let mut order: Vec<usize> = (0..boxes.len())
            .filter(|&index| !expanded[index].is_empty())
            .collect();
        let mut nodes = Vec::new();
        let root = if order.is_empty() {
            None
        } else {
            let end = order.len();
            Some(build_node(&mut order, 0, end, &expanded, &mut nodes))
        };
        Self {
            boxes: boxes.to_vec(),
            expanded,
            order,
            nodes,
            root,
            tolerance,
        }
    }

    /// Number of input primitives (including empty boxes).
    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    /// True when there are no input primitives.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Original (unexpanded) primitive boxes.
    pub fn boxes(&self) -> &[Aabb3] {
        &self.boxes
    }

    /// Expanded primitive boxes used for overlap tests.
    pub fn expanded_boxes(&self) -> &[Aabb3] {
        &self.expanded
    }

    /// Expansion tolerance in millimetres.
    pub fn tolerance(&self) -> f64 {
        self.tolerance
    }

    /// Number of BVH nodes.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Tree depth, zero for an empty tree.
    pub fn depth(&self) -> usize {
        fn visit(nodes: &[Node], index: usize) -> usize {
            match nodes[index].kind {
                NodeKind::Leaf { .. } => 1,
                NodeKind::Internal { left, right } => {
                    1 + visit(nodes, left).max(visit(nodes, right))
                }
            }
        }
        self.root.map(|root| visit(&self.nodes, root)).unwrap_or(0)
    }

    /// Return all primitive indices whose expanded box overlaps `query`.
    pub fn query_box(&self, query: Aabb3) -> Vec<usize> {
        self.query_box_with_stats(query).0
    }

    /// Return overlapping primitive indices and traversal statistics.
    pub fn query_box_with_stats(&self, query: Aabb3) -> (Vec<usize>, QueryStats) {
        let mut hits = Vec::new();
        let mut stats = QueryStats::default();
        let Some(root) = self.root else {
            return (hits, stats);
        };
        if query.is_empty() {
            return (hits, stats);
        }
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            stats.nodes_visited += 1;
            if !aabb_overlap(node.bounds, query) {
                continue;
            }
            match node.kind {
                NodeKind::Leaf { start, end } => {
                    stats.leaves_visited += 1;
                    for &primitive in &self.order[start..end] {
                        stats.primitives_tested += 1;
                        if aabb_overlap(self.expanded[primitive], query) {
                            hits.push(primitive);
                        }
                    }
                }
                NodeKind::Internal { left, right } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
        hits.sort_unstable();
        (hits, stats)
    }

    /// Return every unordered pair `(i, j)` with `i < j` whose expanded
    /// boxes overlap.
    pub fn overlapping_pairs(&self) -> Vec<(usize, usize)> {
        self.overlapping_pairs_with_stats().0
    }

    /// Return overlapping pairs and pair-traversal statistics.
    pub fn overlapping_pairs_with_stats(&self) -> (Vec<(usize, usize)>, PairQueryStats) {
        let mut pairs = Vec::new();
        let mut stats = PairQueryStats::default();
        let Some(root) = self.root else {
            return (pairs, stats);
        };
        enum Task {
            Same(usize),
            Pair(usize, usize),
        }
        let mut stack = vec![Task::Same(root)];
        while let Some(task) = stack.pop() {
            match task {
                Task::Same(index) => {
                    let node = &self.nodes[index];
                    stats.nodes_visited += 1;
                    match node.kind {
                        NodeKind::Leaf { start, end } => {
                            for a in start..end {
                                for b in (a + 1)..end {
                                    stats.leaf_pairs_tested += 1;
                                    let first = self.order[a];
                                    let second = self.order[b];
                                    if aabb_overlap(self.expanded[first], self.expanded[second]) {
                                        let (low, high) = if first < second {
                                            (first, second)
                                        } else {
                                            (second, first)
                                        };
                                        pairs.push((low, high));
                                    }
                                }
                            }
                        }
                        NodeKind::Internal { left, right } => {
                            stack.push(Task::Pair(left, right));
                            stack.push(Task::Same(right));
                            stack.push(Task::Same(left));
                        }
                    }
                }
                Task::Pair(left_index, right_index) => {
                    let left_node = &self.nodes[left_index];
                    let right_node = &self.nodes[right_index];
                    stats.nodes_visited += 1;
                    if !aabb_overlap(left_node.bounds, right_node.bounds) {
                        continue;
                    }
                    match (left_node.kind, right_node.kind) {
                        (
                            NodeKind::Leaf { start: s1, end: e1 },
                            NodeKind::Leaf { start: s2, end: e2 },
                        ) => {
                            for a in s1..e1 {
                                for b in s2..e2 {
                                    stats.leaf_pairs_tested += 1;
                                    let first = self.order[a];
                                    let second = self.order[b];
                                    if aabb_overlap(self.expanded[first], self.expanded[second]) {
                                        let (low, high) = if first < second {
                                            (first, second)
                                        } else {
                                            (second, first)
                                        };
                                        pairs.push((low, high));
                                    }
                                }
                            }
                        }
                        (NodeKind::Leaf { .. }, NodeKind::Internal { left, right }) => {
                            stack.push(Task::Pair(left_index, right));
                            stack.push(Task::Pair(left_index, left));
                        }
                        (NodeKind::Internal { left, right }, NodeKind::Leaf { .. }) => {
                            stack.push(Task::Pair(right, right_index));
                            stack.push(Task::Pair(left, right_index));
                        }
                        (
                            NodeKind::Internal { left, right },
                            NodeKind::Internal { .. },
                        ) => {
                            stack.push(Task::Pair(right, right_index));
                            stack.push(Task::Pair(left, right_index));
                        }
                    }
                }
            }
        }
        pairs.sort_unstable();
        stats.pairs_found = pairs.len();
        (pairs, stats)
    }

    /// Nearest primitive box to a point, using exact distances to original
    /// (unexpanded) boxes and branch-and-bound pruning over the tree.
    pub fn distance_to_point(&self, point: Point3) -> Option<(usize, f64)> {
        self.distance_to_point_with_stats(point).0
    }

    /// Nearest primitive box to a point plus traversal statistics.
    pub fn distance_to_point_with_stats(
        &self,
        point: Point3,
    ) -> (Option<(usize, f64)>, QueryStats) {
        let mut best: Option<(usize, f64)> = None;
        let mut stats = QueryStats::default();
        if !point.is_finite() {
            return (best, stats);
        }
        let Some(root) = self.root else {
            return (best, stats);
        };
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            stats.nodes_visited += 1;
            let lower = point_aabb_distance(point, node.bounds);
            if best.is_some_and(|(_, best_distance)| lower > best_distance) {
                continue;
            }
            match node.kind {
                NodeKind::Leaf { start, end } => {
                    stats.leaves_visited += 1;
                    for &primitive in &self.order[start..end] {
                        stats.primitives_tested += 1;
                        let distance = point_aabb_distance(point, self.boxes[primitive]);
                        let replace = match best {
                            None => true,
                            Some((best_index, best_distance)) => {
                                distance < best_distance
                                    || (distance == best_distance && primitive < best_index)
                            }
                        };
                        if replace {
                            best = Some((primitive, distance));
                        }
                    }
                }
                NodeKind::Internal { left, right } => {
                    let left_distance = point_aabb_distance(point, self.nodes[left].bounds);
                    let right_distance = point_aabb_distance(point, self.nodes[right].bounds);
                    if left_distance <= right_distance {
                        stack.push(right);
                        stack.push(left);
                    } else {
                        stack.push(left);
                        stack.push(right);
                    }
                }
            }
        }
        (best, stats)
    }

    /// Nearest primitive box to a query box, using exact distances to
    /// original boxes.
    pub fn distance_to_aabb(&self, query: Aabb3) -> Option<(usize, f64)> {
        self.distance_to_aabb_with_stats(query).0
    }

    /// Nearest primitive box to a query box plus traversal statistics.
    pub fn distance_to_aabb_with_stats(
        &self,
        query: Aabb3,
    ) -> (Option<(usize, f64)>, QueryStats) {
        let mut best: Option<(usize, f64)> = None;
        let mut stats = QueryStats::default();
        if query.is_empty() {
            return (best, stats);
        }
        let Some(root) = self.root else {
            return (best, stats);
        };
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            stats.nodes_visited += 1;
            let lower = aabb_distance(query, node.bounds);
            if best.is_some_and(|(_, best_distance)| lower > best_distance) {
                continue;
            }
            match node.kind {
                NodeKind::Leaf { start, end } => {
                    stats.leaves_visited += 1;
                    for &primitive in &self.order[start..end] {
                        stats.primitives_tested += 1;
                        let distance = aabb_distance(query, self.boxes[primitive]);
                        let replace = match best {
                            None => true,
                            Some((best_index, best_distance)) => {
                                distance < best_distance
                                    || (distance == best_distance && primitive < best_index)
                            }
                        };
                        if replace {
                            best = Some((primitive, distance));
                        }
                    }
                }
                NodeKind::Internal { left, right } => {
                    let left_distance = aabb_distance(query, self.nodes[left].bounds);
                    let right_distance = aabb_distance(query, self.nodes[right].bounds);
                    if left_distance <= right_distance {
                        stack.push(right);
                        stack.push(left);
                    } else {
                        stack.push(left);
                        stack.push(right);
                    }
                }
            }
        }
        (best, stats)
    }

    /// Rebuild the BVH from the originally supplied boxes transformed by a
    /// rigid motion, preserving the expansion tolerance.
    pub fn transformed(&self, transform: &Transform3) -> Self {
        let boxes: Vec<Aabb3> = self
            .boxes
            .iter()
            .map(|bounds| {
                if bounds.is_empty() {
                    Aabb3::empty()
                } else {
                    transform.transform_aabb(bounds)
                }
            })
            .collect();
        Self::build_with_tolerance(&boxes, self.tolerance)
    }
}

fn axis_centroid(bounds: Aabb3, axis: usize) -> f64 {
    match axis {
        0 => 0.5 * (bounds.min.x + bounds.max.x),
        1 => 0.5 * (bounds.min.y + bounds.max.y),
        _ => 0.5 * (bounds.min.z + bounds.max.z),
    }
}

fn build_node(
    order: &mut [usize],
    start: usize,
    end: usize,
    expanded: &[Aabb3],
    nodes: &mut Vec<Node>,
) -> usize {
    let mut bounds = Aabb3::empty();
    for &index in &order[start..end] {
        bounds.include_aabb(expanded[index]);
    }
    if end - start <= LEAF_CAPACITY {
        let id = nodes.len();
        nodes.push(Node {
            bounds,
            kind: NodeKind::Leaf { start, end },
        });
        return id;
    }
    let extents = bounds.extents().unwrap_or_default();
    let axis = if extents.x >= extents.y && extents.x >= extents.z {
        0
    } else if extents.y >= extents.z {
        1
    } else {
        2
    };
    order[start..end].sort_by(|&a, &b| {
        let ca = axis_centroid(expanded[a], axis);
        let cb = axis_centroid(expanded[b], axis);
        ca.total_cmp(&cb).then_with(|| a.cmp(&b))
    });
    let mid = start + (end - start) / 2;
    let id = nodes.len();
    nodes.push(Node {
        bounds,
        kind: NodeKind::Internal { left: 0, right: 0 },
    });
    let left = build_node(order, start, mid, expanded, nodes);
    let right = build_node(order, mid, end, expanded, nodes);
    nodes[id].kind = NodeKind::Internal { left, right };
    id
}

/// True when two boxes intersect inclusively in all three axes.
pub fn aabb_overlap(a: Aabb3, b: Aabb3) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.min.x <= b.max.x
        && a.max.x >= b.min.x
        && a.min.y <= b.max.y
        && a.max.y >= b.min.y
        && a.min.z <= b.max.z
        && a.max.z >= b.min.z
}

/// Euclidean distance between two boxes; zero when they overlap. Empty boxes
/// have infinite distance.
pub fn aabb_distance(a: Aabb3, b: Aabb3) -> f64 {
    if a.is_empty() || b.is_empty() {
        return f64::INFINITY;
    }
    let dx = (a.min.x - b.max.x).max(b.min.x - a.max.x).max(0.0);
    let dy = (a.min.y - b.max.y).max(b.min.y - a.max.y).max(0.0);
    let dz = (a.min.z - b.max.z).max(b.min.z - a.max.z).max(0.0);
    dx.hypot(dy).hypot(dz)
}

/// Euclidean distance from a point to a box; zero when inside.
pub fn point_aabb_distance(point: Point3, bounds: Aabb3) -> f64 {
    if bounds.is_empty() {
        return f64::INFINITY;
    }
    let dx = if point.x < bounds.min.x {
        bounds.min.x - point.x
    } else if point.x > bounds.max.x {
        point.x - bounds.max.x
    } else {
        0.0
    };
    let dy = if point.y < bounds.min.y {
        bounds.min.y - point.y
    } else if point.y > bounds.max.y {
        point.y - bounds.max.y
    } else {
        0.0
    };
    let dz = if point.z < bounds.min.z {
        bounds.min.z - point.z
    } else if point.z > bounds.max.z {
        point.z - bounds.max.z
    } else {
        0.0
    };
    dx.hypot(dy).hypot(dz)
}

/// Expand every face of a box outward by `amount`; empty boxes stay empty.
pub fn expand_aabb(bounds: Aabb3, amount: f64) -> Aabb3 {
    if bounds.is_empty() || !amount.is_finite() || amount == 0.0 {
        return bounds;
    }
    let min = Point3::new(
        bounds.min.x - amount,
        bounds.min.y - amount,
        bounds.min.z - amount,
    );
    let max = Point3::new(
        bounds.max.x + amount,
        bounds.max.y + amount,
        bounds.max.z + amount,
    );
    Aabb3::from_min_max(min, max).unwrap_or(bounds)
}
