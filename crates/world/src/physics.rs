//! Rigid-body physics data of blocks (ADR-0019, `moving-structures.md`
//! "Block physics data"): the optional `[physics]` table of a block file and
//! the `physics:*` tag presets.
//!
//! The engine only stores these values. Grids (`sim::grids`, the
//! `moving_grids` capability) sum them into mass properties, colliders and
//! forces; nothing else reads them.

use serde::Deserialize;

use crate::registry::{Collision, RegistryError};

/// Physics properties of one block state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockPhysics {
    /// Mass in "kg"; 0 for blocks without collision.
    pub mass: f32,
    /// Moment of inertia about the block's center per axis, as a multiplier of
    /// the mass (a uniform unit cube is 1/6 on every axis).
    pub inertia: [f32; 3],
    /// Displaced volume for buoyancy, m³.
    pub volume: f32,
    /// Coulomb friction coefficient.
    pub friction: f32,
    /// Bounciness, `0..=1`.
    pub restitution: f32,
    /// Breaks when an impact exceeds [`Self::break_energy`].
    pub fragile: bool,
    /// Impact energy that breaks a fragile block.
    pub break_energy: f32,
    /// Upward floating force per block at pressure 1 (floating blocks).
    pub lift: f32,
    /// Counts as connected for assembly (`physics:structural`).
    pub structural: bool,
    /// A fluid that grids float in (buoyancy uses the dimension's density).
    pub fluid: bool,
}

/// Inertia multiplier of a uniform unit cube about its center: `(1² + 1²) / 12`.
pub const CUBE_INERTIA: f32 = 1.0 / 6.0;

impl BlockPhysics {
    /// No mass, no volume: air and other blocks without collision.
    pub const NONE: Self = Self {
        mass: 0.0,
        inertia: [CUBE_INERTIA; 3],
        volume: 0.0,
        friction: 0.0,
        restitution: 0.0,
        fragile: false,
        break_energy: 400.0,
        lift: 0.0,
        structural: false,
        fluid: false,
    };
    /// A solid unit cube of density 1.
    pub const CUBE: Self = Self {
        mass: 1.0,
        inertia: [CUBE_INERTIA; 3],
        volume: 1.0,
        friction: 0.8,
        restitution: 0.0,
        fragile: false,
        break_energy: 400.0,
        lift: 0.0,
        structural: false,
        fluid: false,
    };

    /// Defaults derived from the collision shape. Model shapes count as a full
    /// cube until block models have collision boxes.
    #[must_use]
    pub fn default_for(collision: Collision) -> Self {
        match collision {
            Collision::Full | Collision::Model => Self::CUBE,
            Collision::None => Self::NONE,
        }
    }

    /// Whether the block takes part in a grid's collider and mass.
    #[must_use]
    pub fn is_solid(&self) -> bool {
        self.mass > 0.0
    }
}

/// The `[physics]` table of a block file; every field is optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RawPhysics {
    mass: Option<f32>,
    inertia: Option<[f32; 3]>,
    volume: Option<f32>,
    friction: Option<f32>,
    restitution: Option<f32>,
    fragile: Option<bool>,
    break_energy: Option<f32>,
    lift: Option<f32>,
    fluid: Option<bool>,
}

/// The physics tags (`moving-structures.md`): presets applied before the
/// block's own `[physics]` values.
pub const PHYSICS_TAGS: [&str; 5] = [
    "physics:light",
    "physics:heavy",
    "physics:slippery",
    "physics:bouncy",
    "physics:structural",
];

/// Resolves a block's physics: defaults from the collision shape, then the
/// `physics:*` tags in order, then the `[physics]` table. Unknown `physics:*`
/// tags and out-of-range values are errors; other tags are ignored here.
pub fn resolve(
    id: &str,
    collision: Collision,
    tags: &[String],
    raw: Option<&RawPhysics>,
) -> Result<BlockPhysics, RegistryError> {
    let bad = |what: &str| RegistryError::Parse(format!("block {id:?}: {what}"));
    let mut p = BlockPhysics::default_for(collision);
    for tag in tags.iter().filter(|t| t.starts_with("physics:")) {
        match tag.as_str() {
            "physics:light" => p.mass *= 0.25,
            "physics:heavy" => p.mass *= 4.0,
            "physics:slippery" => p.friction = 0.05,
            "physics:bouncy" => p.restitution = 0.8,
            "physics:structural" => p.structural = true,
            other => return Err(bad(&format!("unknown physics tag {other:?}"))),
        }
    }
    if let Some(r) = raw {
        p.mass = r.mass.unwrap_or(p.mass);
        p.inertia = r.inertia.unwrap_or(p.inertia);
        p.volume = r.volume.unwrap_or(p.volume);
        p.friction = r.friction.unwrap_or(p.friction);
        p.restitution = r.restitution.unwrap_or(p.restitution);
        p.fragile = r.fragile.unwrap_or(p.fragile);
        p.break_energy = r.break_energy.unwrap_or(p.break_energy);
        p.lift = r.lift.unwrap_or(p.lift);
        p.fluid = r.fluid.unwrap_or(p.fluid);
    }
    let finite_non_negative = |v: f32| v.is_finite() && v >= 0.0;
    if !(finite_non_negative(p.mass)
        && p.inertia.iter().all(|&v| finite_non_negative(v))
        && finite_non_negative(p.volume)
        && finite_non_negative(p.friction)
        && (0.0..=1.0).contains(&p.restitution)
        && finite_non_negative(p.break_energy)
        && p.lift.is_finite())
    {
        return Err(bad("physics values out of range"));
    }
    if p.fluid && collision != Collision::None {
        return Err(bad("a fluid must have collision = \"none\""));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_collision_shape() {
        assert_eq!(
            resolve("a:b", Collision::Full, &[], None),
            Ok(BlockPhysics::CUBE)
        );
        assert_eq!(
            resolve("a:b", Collision::None, &[], None),
            Ok(BlockPhysics::NONE)
        );
        assert!(!BlockPhysics::NONE.is_solid());
    }

    #[test]
    fn tags_then_table() {
        let raw: RawPhysics = toml::from_str("friction = 0.3").expect("valid");
        let tags = vec![
            "physics:heavy".into(),
            "physics:bouncy".into(),
            "x:y".into(),
        ];
        let p = resolve("a:b", Collision::Full, &tags, Some(&raw)).expect("valid");
        assert_eq!(p.mass, 4.0);
        assert_eq!(p.restitution, 0.8);
        assert_eq!(p.friction, 0.3);
    }

    #[test]
    fn bad_values_are_errors() {
        let raw: RawPhysics = toml::from_str("mass = -1.0").expect("valid toml");
        assert!(resolve("a:b", Collision::Full, &[], Some(&raw)).is_err());
        let raw: RawPhysics = toml::from_str("restitution = 2.0").expect("valid toml");
        assert!(resolve("a:b", Collision::Full, &[], Some(&raw)).is_err());
        assert!(resolve("a:b", Collision::Full, &["physics:fast".into()], None).is_err());
        let raw: RawPhysics = toml::from_str("fluid = true").expect("valid toml");
        assert!(resolve("a:b", Collision::Full, &[], Some(&raw)).is_err());
        assert!(toml::from_str::<RawPhysics>("weight = 1.0").is_err());
    }
}
