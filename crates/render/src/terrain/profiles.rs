//! Quality profiles (`meshing-and-rendering.md`, "Render graph and
//! profiles"): render distance never below 8 chunks (PRD §14).

use serde::{Deserialize, Serialize};

/// A named set of render settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QualityProfile {
    /// 8 chunks, optional passes off.
    Low,
    /// 12 chunks.
    Default,
    /// 16 chunks, fog fades later.
    High,
    /// 24 chunks (discrete GPUs). Farther terrain comes from LOD.
    Ultra,
}

/// The smallest render distance, in chunks (PRD §14).
pub const MIN_RENDER_DISTANCE: u32 = 8;

/// The largest full-data render distance, in chunks.
///
/// 32 + 4 columns of margin each way fit the light indirection's 80 columns
/// (T1-31). Past it the land comes from far LOD: full data that far would
/// take gigabytes (`lod.md`, "Budget").
pub const MAX_RENDER_DISTANCE: u32 = 32;
// The kept area (render distance + 2 for light and meshing + 2 of unload
// margin, each way) must fit the toroidal light indirection.
const _: () = assert!((MAX_RENDER_DISTANCE + 4) * 2 < super::light_atlas::INDIRECTION[0]);

/// Settings derived from a profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderSettings {
    /// Full-data render distance in chunks (16 blocks).
    pub render_distance: u32,
    /// Fraction of the render distance where fog starts.
    pub fog_start: f32,
    /// Mipmapped texture sampling (off = nearest only).
    pub mipmaps: bool,
    /// Cave culling (always on; kept as a switch for profiling).
    pub cave_culling: bool,
    /// Smooth light (T1-36).
    pub smooth_light: bool,
    /// Ambient occlusion: darker inner corners (T1-36, own switch T1-48).
    pub ambient_occlusion: bool,
    /// Distance fog at the edge of the loaded terrain (T1-48: can be off).
    pub fog: bool,
    /// Translucent (blended, sorted) water; off draws it solid (T1-50).
    pub translucent_water: bool,
    /// Brightness `0..=1`: lifts dark light levels (T1-48); 0 = unchanged.
    pub brightness: f32,
}

impl QualityProfile {
    /// The profile's settings.
    #[must_use]
    pub fn settings(self) -> RenderSettings {
        match self {
            Self::Low => RenderSettings {
                render_distance: 8,
                fog_start: 0.6,
                mipmaps: false,
                cave_culling: true,
                smooth_light: false,
                ambient_occlusion: false,
                fog: true,
                translucent_water: true,
                brightness: 0.0,
            },
            Self::Default => RenderSettings {
                render_distance: 12,
                fog_start: 0.7,
                mipmaps: true,
                cave_culling: true,
                smooth_light: true,
                ambient_occlusion: true,
                fog: true,
                translucent_water: true,
                brightness: 0.0,
            },
            Self::High => RenderSettings {
                render_distance: 16,
                fog_start: 0.8,
                mipmaps: true,
                cave_culling: true,
                smooth_light: true,
                ambient_occlusion: true,
                fog: true,
                translucent_water: true,
                brightness: 0.0,
            },
            Self::Ultra => RenderSettings {
                render_distance: 24,
                fog_start: 0.85,
                mipmaps: true,
                cave_culling: true,
                smooth_light: true,
                ambient_occlusion: true,
                fog: true,
                translucent_water: true,
                brightness: 0.0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_and_floor() {
        assert_eq!(QualityProfile::Default.settings().render_distance, 12);
        for p in [
            QualityProfile::Low,
            QualityProfile::Default,
            QualityProfile::High,
            QualityProfile::Ultra,
        ] {
            assert!(
                p.settings().render_distance >= MIN_RENDER_DISTANCE,
                "PRD §14: never below 8 chunks"
            );
        }
    }
}
