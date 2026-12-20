//! Pose graph: pairwise edges, connected components, maximum spanning
//! tree, and the initial global layout from a BFS over that tree.

use std::collections::{BTreeMap, VecDeque};

use crate::geometry::{Point, Rigid};

/// A confirmed overlap: `model` maps tile `i`'s local pixel coordinates
/// to tile `j`'s. `src_pts`/`dst_pts` are the inlier correspondences
/// (full resolution), used by bundle adjustment.
#[derive(Clone, Debug)]
pub struct Edge {
    pub i: usize,
    pub j: usize,
    pub model: Rigid,
    pub num_inliers: usize,
    pub src_pts: Vec<Point>,
    pub dst_pts: Vec<Point>,
}

/// Global pose (local -> canvas) of every tile that has one.
pub type Poses = BTreeMap<usize, Rigid>;

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        UnionFind {
            parent: (0..n).collect(),
        }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        self.parent[ra] = rb;
        true
    }
}

/// Groups of tile indices connected by edges. Groups are ordered by
/// their first-seen member and members are ascending - the same order
/// the Python `defaultdict` produces.
pub fn connected_components(n: usize, edges: &[Edge]) -> Vec<Vec<usize>> {
    let mut uf = UnionFind::new(n);
    for e in edges {
        uf.union(e.i, e.j);
    }
    let mut order: Vec<usize> = Vec::new();
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let root = uf.find(i);
        if !groups.contains_key(&root) {
            order.push(root);
        }
        groups.entry(root).or_default().push(i);
    }
    order
        .into_iter()
        .map(|r| groups.remove(&r).unwrap_or_default())
        .collect()
}

/// Kruskal maximum spanning tree by inlier count. The sort is stable, so
/// ties keep the canonical (i, j) edge order.
pub fn max_spanning_tree(n: usize, edges: &[Edge]) -> Vec<Edge> {
    let mut sorted: Vec<&Edge> = edges.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.num_inliers));
    let mut uf = UnionFind::new(n);
    sorted
        .into_iter()
        .filter(|e| uf.union(e.i, e.j))
        .cloned()
        .collect()
}

/// BFS the spanning tree from `ref_index` (pose = identity). Tiles not
/// reachable from it get no pose.
pub fn initial_poses(n: usize, tree: &[Edge], ref_index: usize) -> Poses {
    // (neighbour, transform neighbour-local -> current-local)
    let mut adj: Vec<Vec<(usize, Rigid)>> = vec![Vec::new(); n];
    for e in tree {
        // known = i, new = j: j -> i is the inverse of the stored i -> j
        adj[e.i].push((e.j, e.model.inverse()));
        // known = j, new = i: the stored i -> j as is
        adj[e.j].push((e.i, e.model));
    }
    let mut poses = Poses::new();
    poses.insert(ref_index, Rigid::identity());
    let mut queue = VecDeque::from([ref_index]);
    while let Some(cur) = queue.pop_front() {
        let pose_cur = poses[&cur];
        for (nbr, to_cur) in &adj[cur] {
            if poses.contains_key(nbr) {
                continue;
            }
            poses.insert(*nbr, to_cur.then(&pose_cur));
            queue.push_back(*nbr);
        }
    }
    poses
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Edges between tiles with known global poses, with exact
    /// correspondences on a small grid of points.
    pub fn synthetic_edges(truth: &[Rigid], pairs: &[(usize, usize, usize)]) -> Vec<Edge> {
        pairs
            .iter()
            .map(|&(i, j, inl)| {
                // i -> j = inverse(pose_j) after pose_i
                let model = truth[i].then(&truth[j].inverse());
                let src: Vec<Point> = (0..30)
                    .map(|k| Point::new((k % 6) as f64 * 50.0, (k / 6) as f64 * 40.0))
                    .collect();
                let dst = src.iter().map(|p| model.apply(p)).collect();
                Edge {
                    i,
                    j,
                    model,
                    num_inliers: inl,
                    src_pts: src,
                    dst_pts: dst,
                }
            })
            .collect()
    }

    #[test]
    fn components_and_tree() {
        let truth: Vec<Rigid> = (0..5)
            .map(|k| Rigid::from_angle(0.01 * k as f64, 100.0 * k as f64, 0.0))
            .collect();
        let edges = synthetic_edges(&truth, &[(0, 1, 50), (1, 2, 40), (0, 2, 90), (3, 4, 30)]);
        assert_eq!(
            connected_components(5, &edges),
            vec![vec![0, 1, 2], vec![3, 4]]
        );
        let tree = max_spanning_tree(5, &edges);
        let pairs: Vec<(usize, usize)> = tree.iter().map(|e| (e.i, e.j)).collect();
        assert_eq!(pairs, vec![(0, 2), (0, 1), (3, 4)]);
    }

    #[test]
    fn bfs_reproduces_truth_relative_to_reference() {
        let truth: Vec<Rigid> = (0..4)
            .map(|k| Rigid::from_angle(0.02 * k as f64 - 0.03, 300.0 * k as f64, 7.0 * k as f64))
            .collect();
        let edges = synthetic_edges(&truth, &[(0, 1, 10), (2, 1, 10), (2, 3, 10)]);
        let poses = initial_poses(4, &edges, 0);
        let to_ref = truth[0].inverse();
        for k in 0..4 {
            let expect = truth[k].then(&to_ref);
            assert!((poses[&k].theta() - expect.theta()).abs() < 1e-12);
            assert!((poses[&k].t - expect.t).norm() < 1e-9);
        }
    }
}
