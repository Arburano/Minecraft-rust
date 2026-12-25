//! Riding a moving grid (T4-05, `moving-structures.md` "Entities on grids"):
//! an attached body lives in grid coordinates and moves against the grid's
//! blocks with the normal player step, so a turning or fast grid does not
//! disturb it. The server decides when a body attaches and detaches; both
//! sides step it the same way.

use glam::{DQuat, DVec3};
use world::coords::BlockPos;
use world::{BlockStateId, Collision, Registry};

use super::{Grid, GridPose};
use crate::physics::{BlockQuery, PlayerBody};

/// The deck must be this close under the feet for a body to attach.
const ATTACH_DEPTH: f64 = 0.3;
/// A rider stays while the grid has a block this far under its feet (so
/// jumping keeps it on board, stepping over the edge does not).
const KEEP_DEPTH: f64 = 3.0;
/// Grids tilted further than this (cosine of the angle of their up axis)
/// cannot be boarded: the deck is not a floor.
const MIN_UP: f64 = 0.94;

/// A grid's blocks as the world of a rider.
pub struct GridBlocks<'a> {
    /// The grid.
    pub grid: &'a Grid,
    /// Block properties.
    pub registry: &'a Registry,
}

impl BlockQuery for GridBlocks<'_> {
    fn collides(&self, pos: BlockPos) -> bool {
        let state = self.grid.block(pos);
        state != BlockStateId::AIR && self.registry.props(state).collision != Collision::None
    }

    fn is_fluid(&self, _pos: BlockPos) -> bool {
        false
    }
}

fn rotation(pose: &GridPose) -> DQuat {
    pose.rotation.as_dquat().normalize()
}

/// The turn of a grid about the world's up axis, in the player's yaw sense
/// (0 towards −Z, positive towards −X).
#[must_use]
pub fn grid_yaw(pose: &GridPose) -> f64 {
    let forward = rotation(pose) * DVec3::NEG_Z;
    libm::atan2(-forward.x, -forward.z)
}

/// A rider's position in the world.
#[must_use]
pub fn to_world(pose: &GridPose, local: DVec3) -> DVec3 {
    pose.position + rotation(pose) * local
}

/// A world position in grid coordinates.
#[must_use]
pub fn to_local(pose: &GridPose, world: DVec3) -> DVec3 {
    rotation(pose).inverse() * (world - pose.position)
}

/// Whether the grid has a block within `depth` under a box `width` wide
/// standing at `feet` (grid coordinates).
fn supported(blocks: &GridBlocks<'_>, feet: DVec3, width: f64, depth: f64) -> bool {
    let h = width / 2.0;
    let lo = (feet - DVec3::new(h, depth, h)).floor().as_ivec3();
    let hi = (feet + DVec3::new(h - 1e-9, 0.0, h - 1e-9))
        .floor()
        .as_ivec3();
    (lo.y..=hi.y).any(|y| {
        (lo.z..=hi.z).any(|z| (lo.x..=hi.x).any(|x| blocks.collides(BlockPos::new(x, y, z))))
    })
}

/// The velocity of the grid's point at `world`, blocks per tick; `center` is
/// the grid's center of mass in the world.
fn point_velocity(grid: &Grid, center: DVec3, world: DVec3, tick_rate: f64) -> DVec3 {
    let v =
        grid.velocity.linear.as_dvec3() + grid.velocity.angular.as_dvec3().cross(world - center);
    v / tick_rate
}

fn center(grid: &Grid) -> DVec3 {
    let local = grid.mass().props().map_or(DVec3::ZERO, |p| p.center);
    grid.pose.to_world(local)
}

/// The rider a world `body` becomes if it stands on the grid's deck: the
/// body in grid coordinates, its velocity relative to the deck.
#[must_use]
pub fn board(
    grid: &Grid,
    registry: &Registry,
    body: &PlayerBody,
    width: f64,
    tick_rate: f64,
) -> Option<PlayerBody> {
    if body.flying || (rotation(&grid.pose) * DVec3::Y).y < MIN_UP {
        return None;
    }
    let local = to_local(&grid.pose, body.pos);
    let relative = body.vel - point_velocity(grid, center(grid), body.pos, tick_rate);
    // Not on the way up: someone jumping past the deck is not aboard.
    if relative.y > 0.05 {
        return None;
    }
    let blocks = GridBlocks { grid, registry };
    // Stand the feet on the deck: they may be a little inside it, since the
    // grid moved into them.
    let top = (local.y + ATTACH_DEPTH).floor();
    let feet = if supported(
        &blocks,
        DVec3::new(local.x, top - 0.01, local.z),
        width,
        0.0,
    ) {
        DVec3::new(local.x, top, local.z)
    } else {
        local
    };
    if !supported(&blocks, feet, width, ATTACH_DEPTH) {
        return None;
    }
    // Head room, so nobody is pulled into a hull from outside.
    let head = BlockPos::new(
        feet.x.floor() as i32,
        (feet.y + 1.0).floor() as i32,
        feet.z.floor() as i32,
    );
    if blocks.collides(head) {
        return None;
    }
    let inverse = rotation(&grid.pose).inverse();
    let mut vel = inverse * relative;
    vel.y = vel.y.min(0.0);
    Some(PlayerBody {
        pos: feet,
        vel,
        ..*body
    })
}

/// Whether a rider is still aboard.
#[must_use]
pub fn still_aboard(grid: &Grid, registry: &Registry, local: &PlayerBody, width: f64) -> bool {
    !local.flying && supported(&GridBlocks { grid, registry }, local.pos, width, KEEP_DEPTH)
}

/// The world body of a rider that leaves the grid: it keeps the deck's
/// velocity.
#[must_use]
pub fn leave(grid: &Grid, local: &PlayerBody, tick_rate: f64) -> PlayerBody {
    let pos = to_world(&grid.pose, local.pos);
    PlayerBody {
        pos,
        vel: rotation(&grid.pose) * local.vel + point_velocity(grid, center(grid), pos, tick_rate),
        ..*local
    }
}

// Test setup only: nothing here has to agree across platforms (T1-68).
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::super::tests::registry;
    use super::super::{GridId, GridVelocity};
    use super::*;
    use crate::physics::{PhysicsConfig, PlayerInput, step};
    use glam::{Quat, Vec3};

    /// A 9×9 deck with its top at local y = 1.
    fn deck() -> (Grid, Registry) {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let mut g = Grid::new(GridId(1));
        for x in 0..9 {
            for z in 0..9 {
                g.set_block(BlockPos::new(x, 0, z), stone, &reg)
                    .expect("fits");
            }
        }
        g.pose.position = DVec3::new(100.0, 50.0, 100.0);
        (g, reg)
    }

    /// The acceptance case: turning at 1 rad/s and moving at 30 m/s, a rider
    /// stands, walks and jumps as on the ground.
    #[test]
    fn a_rider_stands_walks_and_jumps_on_a_fast_turning_deck() {
        let (mut grid, reg) = deck();
        let cfg = PhysicsConfig::default();
        grid.velocity = GridVelocity {
            linear: Vec3::new(30.0, 0.0, 0.0),
            angular: Vec3::new(0.0, 1.0, 0.0),
        };
        // Standing on the deck in the world, moving with it.
        let feet_local = DVec3::new(4.5, 1.0, 4.5);
        let feet = to_world(&grid.pose, feet_local);
        let body = PlayerBody {
            pos: feet,
            vel: point_velocity(&grid, center(&grid), feet, 20.0),
            on_ground: true,
            ..PlayerBody::default()
        };
        let mut rider = board(&grid, &reg, &body, cfg.width, 20.0).expect("boards");
        assert!((rider.pos - feet_local).length() < 1e-6, "{:?}", rider.pos);
        assert!(rider.vel.length() < 1e-6, "{:?}", rider.vel);

        let mut top = 0.0_f64;
        for tick in 0..60 {
            // The grid moves; the rider does not notice.
            grid.pose.position += grid.velocity.linear.as_dvec3() / 20.0;
            grid.pose.rotation = Quat::from_rotation_y(0.05) * grid.pose.rotation;
            let input = PlayerInput {
                forward: f64::from(u8::from((20..30).contains(&tick))),
                jump: tick == 40,
                ..PlayerInput::default()
            };
            let blocks = GridBlocks {
                grid: &grid,
                registry: &reg,
            };
            step(&mut rider, &input, &cfg, &blocks);
            assert!(still_aboard(&grid, &reg, &rider, cfg.width), "tick {tick}");
            top = top.max(rider.pos.y);
            if tick < 20 {
                assert!((rider.pos - feet_local).length() < 1e-3, "drifted");
            }
        }
        assert!(rider.pos.z < feet_local.z - 1.0, "walked: {:?}", rider.pos);
        assert!(top > 2.0, "jumped: {top}");
        assert!((rider.pos.y - 1.0).abs() < 1e-6 && rider.on_ground);
        // Leaving keeps the deck's speed.
        let out = leave(&grid, &rider, 20.0);
        assert!(out.vel.length() * 20.0 > 20.0, "{:?}", out.vel);
        assert!((out.pos - to_world(&grid.pose, rider.pos)).length() < 1e-9);
    }

    #[test]
    fn boarding_needs_a_deck_underfoot_and_an_upright_grid() {
        let (mut grid, reg) = deck();
        let cfg = PhysicsConfig::default();
        let at = |p: DVec3| PlayerBody {
            pos: p,
            ..PlayerBody::default()
        };
        let on = to_world(&grid.pose, DVec3::new(4.5, 1.05, 4.5));
        assert!(board(&grid, &reg, &at(on), cfg.width, 20.0).is_some());
        for off in [DVec3::new(4.5, 3.0, 4.5), DVec3::new(20.0, 1.0, 4.5)] {
            let p = to_world(&grid.pose, off);
            assert!(board(&grid, &reg, &at(p), cfg.width, 20.0).is_none());
        }
        let flying = PlayerBody {
            flying: true,
            ..at(on)
        };
        assert!(board(&grid, &reg, &flying, cfg.width, 20.0).is_none());
        grid.pose.rotation = Quat::from_rotation_x(1.0);
        let on = to_world(&grid.pose, DVec3::new(4.5, 1.0, 4.5));
        assert!(board(&grid, &reg, &at(on), cfg.width, 20.0).is_none());
        // Past the edge the rider is no longer aboard.
        let (grid, reg) = deck();
        let edge = at(DVec3::new(10.0, 1.0, 4.5));
        assert!(!still_aboard(&grid, &reg, &edge, cfg.width));
    }

    #[test]
    fn yaw_follows_the_player_convention() {
        let pose = GridPose {
            rotation: Quat::from_rotation_y(0.7),
            ..GridPose::default()
        };
        assert!((grid_yaw(&pose) - 0.7).abs() < 1e-6);
    }
}
