//! Which height tiles to draw, by screen-space error (T1-61,
//! `docs/architecture/lod.md`, "GPU-driven far rendering"): the tiles form a
//! quadtree, and a tile is split while it looks bigger than a threshold on
//! screen. This is the CPU reference of the GPU traversal and the fallback
//! where compute or indirect draws are missing.

use crate::tiles::{MAX_LEVEL, TileKey, tile_blocks};

/// An axis-aligned box in blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

/// When a node is fine enough.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detail {
    /// Pixels a length of 1 block covers at a distance of 1 block:
    /// `viewport height / (2 · tan(vertical fov / 2))`.
    pub focal_px: f32,
    /// A node is split while its side covers more pixels than this.
    pub node_px: f32,
}

impl Detail {
    /// Whether a node of side `size` blocks, `distance` blocks away, is to
    /// be split. Written without a division, so the shader can use the same
    /// expression.
    #[must_use]
    pub fn splits(self, size: f32, distance: f32) -> bool {
        size * self.focal_px > self.node_px * distance.max(1.0)
    }
}

/// What a traversal needs to know about the tiles.
pub trait Nodes {
    /// Whether the tile's mesh is ready to draw.
    fn resident(&self, key: TileKey) -> bool;
    /// The least and the greatest height of the tile's mesh.
    fn heights(&self, key: TileKey) -> (f32, f32);
    /// Whether a box may be on screen (the frustum test).
    fn visible(&self, bounds: Bounds) -> bool;
}

/// The result of [`select`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Resident tiles to draw: they cover each area at most once.
    pub draw: Vec<TileKey>,
    /// Tiles the rule wants that are not resident. They do not depend on
    /// the view direction, so turning around asks for nothing new.
    pub request: Vec<TileKey>,
    /// Every tile the rule wants to hold, resident or not: what is drawn,
    /// its ancestors, `request`, and resident tiles below a parent that
    /// still waits for a sibling. A tile not listed here can be dropped.
    pub wanted: Vec<TileKey>,
}

/// The box of a tile with the heights `(low, high)`.
#[must_use]
pub fn bounds(key: TileKey, (low, high): (f32, f32)) -> Bounds {
    let (x, z) = key.origin();
    let size = tile_blocks(key.level) as f32;
    let (x, z) = (x as f32, z as f32);
    Bounds {
        min: [x, low, z],
        max: [x + size, high, z + size],
    }
}

/// The distance from `p` to the nearest point of `b`.
fn distance(p: [f32; 3], b: Bounds) -> f32 {
    let mut sum = 0.0;
    for ((&p, &min), &max) in p.iter().zip(&b.min).zip(&b.max) {
        let d = (min - p).max(p - max).max(0.0);
        sum += d * d;
    }
    sum.sqrt()
}

/// Whether the box's square is within `radius` of `eye` (Chebyshev on the
/// ground, like the rings).
fn within(eye: [f32; 3], radius: f32, b: Bounds) -> bool {
    [0, 2]
        .iter()
        .all(|&a| b.min[a] < eye[a] + radius && b.max[a] > eye[a] - radius)
}

/// The four tiles of the level below that cover `key`.
#[must_use]
pub fn children(key: TileKey) -> [TileKey; 4] {
    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| TileKey {
        level: key.level - 1,
        x: key.x * 2 + i,
        z: key.z * 2 + j,
    })
}

/// Walks the quadtrees of the coarsest tiles within `radius` blocks of
/// `eye`. A tile is split into its children when [`Detail::splits`] says so
/// and every child within the radius is resident; otherwise it is drawn
/// itself, so there are no holes while children are on their way. `out` is
/// cleared first and keeps its capacity.
pub fn select(eye: [f32; 3], detail: Detail, radius: f32, nodes: &impl Nodes, out: &mut Selection) {
    out.draw.clear();
    out.request.clear();
    out.wanted.clear();
    if radius <= 0.0 {
        return;
    }
    let size = tile_blocks(MAX_LEVEL) as f32;
    let first = |p: f32| ((p - radius) / size).floor() as i32;
    let last = |p: f32| ((p + radius) / size).floor() as i32;
    for z in first(eye[2])..=last(eye[2]) {
        for x in first(eye[0])..=last(eye[0]) {
            let root = TileKey {
                level: MAX_LEVEL,
                x,
                z,
            };
            if !within(eye, radius, bounds(root, nodes.heights(root))) {
                continue;
            }
            out.wanted.push(root);
            if nodes.resident(root) {
                walk(root, eye, detail, radius, nodes, true, out);
            } else {
                out.request.push(root);
            }
        }
    }
}

/// Selects inside the resident tile `key`; with `draw` false (an ancestor is
/// drawn in its place) the walk only records what to keep and ask for. No
/// allocation beyond `out`'s; the recursion is at most [`MAX_LEVEL`] deep.
fn walk(
    key: TileKey,
    eye: [f32; 3],
    detail: Detail,
    radius: f32,
    nodes: &impl Nodes,
    draw: bool,
    out: &mut Selection,
) {
    let area = bounds(key, nodes.heights(key));
    if key.level > 1 && detail.splits(tile_blocks(key.level) as f32, distance(eye, area)) {
        let wanted =
            children(key).map(|c| within(eye, radius, bounds(c, nodes.heights(c))).then_some(c));
        let mut ready = true;
        for child in wanted.into_iter().flatten() {
            out.wanted.push(child);
            if !nodes.resident(child) {
                out.request.push(child);
                ready = false;
            }
        }
        for child in wanted.into_iter().flatten() {
            if nodes.resident(child) {
                walk(child, eye, detail, radius, nodes, draw && ready, out);
            }
        }
        if ready {
            return;
        }
    }
    if draw && nodes.visible(area) {
        out.draw.push(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    struct Tiles {
        missing: HashSet<TileKey>,
        /// Only boxes reaching east of this x are on screen.
        east_of: f32,
    }

    impl Nodes for Tiles {
        fn resident(&self, key: TileKey) -> bool {
            !self.missing.contains(&key)
        }
        fn heights(&self, _: TileKey) -> (f32, f32) {
            (60.0, 100.0)
        }
        fn visible(&self, b: Bounds) -> bool {
            b.max[0] > self.east_of
        }
    }

    fn all() -> Tiles {
        Tiles {
            missing: HashSet::new(),
            east_of: f32::NEG_INFINITY,
        }
    }

    /// 1080p with a vertical field of view of 70°.
    const DETAIL: Detail = Detail {
        focal_px: 771.0,
        node_px: 512.0,
    };
    const EYE: [f32; 3] = [100.0, 90.0, 40.0];
    const RADIUS: f32 = 4096.0;

    fn run(nodes: &Tiles) -> Selection {
        let mut out = Selection::default();
        select(EYE, DETAIL, RADIUS, nodes, &mut out);
        out
    }

    /// How many selected tiles cover the block column `(x, z)`.
    fn owners(s: &Selection, x: f32, z: f32) -> usize {
        s.draw
            .iter()
            .filter(|&&k| {
                let b = bounds(k, (0.0, 0.0));
                x >= b.min[0] && x < b.max[0] && z >= b.min[2] && z < b.max[2]
            })
            .count()
    }

    fn covered_once(s: &Selection) {
        let mut x = EYE[0] - RADIUS + 7.0;
        while x < EYE[0] + RADIUS {
            let mut z = EYE[2] - RADIUS + 11.0;
            while z < EYE[2] + RADIUS {
                assert_eq!(owners(s, x, z), 1, "({x}, {z})");
                z += 97.0;
            }
            x += 89.0;
        }
    }

    #[test]
    fn the_whole_radius_is_covered_once_and_finer_near_the_eye() {
        let s = run(&all());
        covered_once(&s);
        assert!(s.request.is_empty());
        let level_at = |x: f32, z: f32| {
            s.draw
                .iter()
                .find(|&&k| {
                    let b = bounds(k, (0.0, 0.0));
                    x >= b.min[0] && x < b.max[0] && z >= b.min[2] && z < b.max[2]
                })
                .map(|k| k.level)
        };
        assert_eq!(level_at(EYE[0], EYE[2]), Some(1));
        assert_eq!(level_at(EYE[0] + 4000.0, EYE[2]), Some(5));
        // No tile looks bigger than the threshold unless it is the finest.
        for &k in &s.draw {
            let d = distance(EYE, bounds(k, (60.0, 100.0)));
            assert!(k.level == 1 || !DETAIL.splits(tile_blocks(k.level) as f32, d));
        }
    }

    #[test]
    fn a_missing_child_leaves_its_parent_drawn_and_is_asked_for() {
        let full = run(&all());
        let fine = *full
            .draw
            .iter()
            .find(|k| k.level == 1)
            .expect("a fine tile");
        let mut nodes = all();
        nodes.missing.insert(fine);
        let s = run(&nodes);
        covered_once(&s);
        assert_eq!(s.request, [fine]);
        let parent = TileKey {
            level: 2,
            x: fine.x.div_euclid(2),
            z: fine.z.div_euclid(2),
        };
        assert!(s.draw.contains(&parent));
        assert!(children(parent).iter().all(|c| !s.draw.contains(c)));
    }

    /// A missing tile draws its parent, but what is resident below the
    /// parent's other children stays wanted, so it is not loaded twice.
    #[test]
    fn a_missing_tile_keeps_the_finer_tiles_beside_it() {
        let full = run(&all());
        let coarse = children(TileKey {
            level: 3,
            x: 0,
            z: 0,
        });
        let mut nodes = all();
        nodes.missing.insert(coarse[0]);
        let s = run(&nodes);
        covered_once(&s);
        for k in &full.wanted {
            let under = k.level == 1 && coarse[1..].iter().any(|&c| children(c).contains(k));
            if under {
                assert!(s.wanted.contains(k), "{k:?} dropped");
                assert!(!s.draw.contains(k), "{k:?} drawn twice");
            }
        }
        assert!(full.draw.iter().all(|k| full.wanted.contains(k)));
    }

    #[test]
    fn the_view_direction_changes_what_is_drawn_but_not_what_is_asked_for() {
        let mut nodes = all();
        let fine = *run(&nodes)
            .draw
            .iter()
            .find(|k| k.level == 1 && k.origin().0 < 0)
            .expect("a fine tile to the west");
        nodes.missing.insert(fine);
        let around = run(&nodes);
        nodes.east_of = EYE[0];
        let east = run(&nodes);
        assert_eq!(east.request, around.request);
        assert!(east.draw.len() < around.draw.len());
        assert!(east.draw.iter().all(|k| around.draw.contains(k)));
    }

    #[test]
    fn a_missing_root_is_only_asked_for_and_no_radius_selects_nothing() {
        let root = TileKey {
            level: MAX_LEVEL,
            x: 0,
            z: 0,
        };
        let mut nodes = all();
        nodes.missing.insert(root);
        let s = run(&nodes);
        assert_eq!(s.request, [root]);
        assert_eq!(owners(&s, EYE[0], EYE[2]), 0);
        let mut out = s;
        select(EYE, DETAIL, 0.0, &nodes, &mut out);
        assert_eq!(out, Selection::default());
    }
}
