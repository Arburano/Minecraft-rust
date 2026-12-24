//! Moving grids the server replicates (T4-05): their blocks, and poses that
//! glide between the last two datagrams.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use glam::{DVec3, Quat};
use protocol::GridPoseUpdate;
use sim::grids::{Grid, GridPose};

/// Longest glide between two poses; a still grid's poses come a second
/// apart and must not stretch a later movement that long.
const MAX_GLIDE: Duration = Duration::from_millis(100);
/// A jump farther than this (blocks) is not glided over.
const TELEPORT: f64 = 16.0;

/// A replicated grid.
#[derive(Debug)]
pub struct ClientGrid {
    /// Its blocks, with the pose it was sent with.
    pub grid: Grid,
    from: GridPose,
    to: GridPose,
    start: Instant,
    glide: Duration,
}

impl ClientGrid {
    /// The pose to draw at `now`.
    #[must_use]
    pub fn pose(&self, now: Instant) -> GridPose {
        let t = if self.glide.is_zero() {
            1.0
        } else {
            (now.saturating_duration_since(self.start).as_secs_f64() / self.glide.as_secs_f64())
                .min(1.0)
        };
        GridPose {
            position: self.from.position.lerp(self.to.position, t),
            rotation: self.from.rotation.slerp(self.to.rotation, t as f32),
        }
    }
}

/// The grids of the current dimension.
#[derive(Default)]
pub struct ClientGrids {
    grids: BTreeMap<u64, ClientGrid>,
    /// Grids whose blocks changed or that went away since the last
    /// [`Self::take_changed`].
    changed: BTreeSet<u64>,
}

impl ClientGrids {
    /// A grid record arrived: new, or its blocks changed.
    pub fn insert(&mut self, grid: Grid, now: Instant) {
        let id = grid.id().0;
        let pose = grid.pose;
        match self.grids.get_mut(&id) {
            // Keep gliding: the record's pose is as new as the datagrams'.
            Some(c) => c.grid = grid,
            None => {
                self.grids.insert(
                    id,
                    ClientGrid {
                        grid,
                        from: pose,
                        to: pose,
                        start: now,
                        glide: Duration::ZERO,
                    },
                );
            }
        }
        self.changed.insert(id);
    }

    /// The server dropped a grid.
    pub fn remove(&mut self, id: u64) {
        if self.grids.remove(&id).is_some() {
            self.changed.insert(id);
        }
    }

    /// Forgets every grid (another dimension).
    pub fn clear(&mut self) {
        self.changed.extend(self.grids.keys().copied());
        self.grids.clear();
    }

    /// Applies the poses of one datagram with origin `origin`; grids not
    /// held are ignored.
    pub fn apply(&mut self, poses: &[GridPoseUpdate], origin: DVec3, now: Instant) {
        for p in poses {
            let Some(c) = self.grids.get_mut(&p.id) else {
                continue;
            };
            let q = |v: i16| f32::from(v) / f32::from(i16::MAX);
            let [x, y, z, w] = p.rotation;
            let rotation = Quat::from_xyzw(q(x), q(y), q(z), q(w));
            if rotation.length_squared() < 0.5 {
                continue;
            }
            let to = GridPose {
                position: origin + glam::Vec3::from_array(p.pos).as_dvec3(),
                rotation: rotation.normalize(),
            };
            let from = c.pose(now);
            let jump = (from.position - to.position).length() > TELEPORT;
            c.glide = if jump {
                Duration::ZERO
            } else {
                now.saturating_duration_since(c.start).min(MAX_GLIDE)
            };
            c.from = if jump { to } else { from };
            c.to = to;
            c.start = now;
        }
    }

    /// One grid.
    #[must_use]
    pub fn get(&self, id: u64) -> Option<&ClientGrid> {
        self.grids.get(&id)
    }

    /// Every grid, by id.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &ClientGrid)> {
        self.grids.iter().map(|(&id, g)| (id, g))
    }

    /// The ids to mesh again (or forget, if [`Self::get`] has none).
    pub fn take_changed(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim::grids::GridId;

    #[test]
    fn poses_glide_and_removals_are_reported() {
        let mut g = ClientGrids::default();
        let t0 = Instant::now();
        g.insert(Grid::new(GridId(3)), t0);
        assert_eq!(g.take_changed(), vec![3]);
        let update = |y: f32| GridPoseUpdate {
            id: 3,
            pos: [0.0, y, 0.0],
            rotation: [0, 0, 0, i16::MAX],
        };
        let ms = Duration::from_millis;
        g.apply(&[update(1.0)], DVec3::ZERO, t0 + ms(50));
        g.apply(&[update(2.0)], DVec3::ZERO, t0 + ms(100));
        let c = g.get(3).expect("held");
        // Half way between what was drawn at the update and the new pose.
        let y = c.pose(t0 + ms(125)).position.y;
        assert!((y - 1.5).abs() < 1e-9, "{y}");
        assert!((c.pose(t0 + ms(400)).position.y - 2.0).abs() < 1e-9);
        // A far jump is not glided over.
        g.apply(&[update(100.0)], DVec3::ZERO, t0 + ms(150));
        let y = g.get(3).expect("held").pose(t0 + ms(150)).position.y;
        assert!((y - 100.0).abs() < 1e-9, "{y}");
        g.remove(3);
        assert_eq!(g.take_changed(), vec![3]);
        assert!(g.get(3).is_none());
    }
}
