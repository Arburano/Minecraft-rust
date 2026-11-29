//! Per-region grid limits (`data/grids/limits.toml`, ADR-0019 §8): merged over
//! the build's mods in load order, like entity limits (T2-10).

use serde::Deserialize;

/// Limits of grids in one region.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridLimits {
    /// Grids per region at most; more are refused.
    pub max_grids: usize,
    /// Blocks per grid at most (start: 32,768).
    pub max_blocks_per_grid: u32,
    /// Physics time per region tick, ms. Over it, the grids farthest from
    /// players are frozen (kept walkable) until there is time again.
    pub physics_ms_per_tick: f64,
}

impl Default for GridLimits {
    fn default() -> Self {
        Self {
            max_grids: 256,
            max_blocks_per_grid: 32_768,
            physics_ms_per_tick: 2.0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialGridLimits {
    max_grids: Option<usize>,
    max_blocks_per_grid: Option<u32>,
    physics_ms_per_tick: Option<f64>,
}

impl GridLimits {
    /// Merges `grids/limits.toml` of every mod in load order: a later mod's
    /// value replaces an earlier one; absent values keep the default.
    pub fn from_mods(mods: &world::ModSet) -> Result<Self, String> {
        let mut out = Self::default();
        for m in mods.mods() {
            let path = m.data_dir().join("grids/limits.toml");
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            out.merge_toml(&text)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(out)
    }

    /// Applies one file over these limits.
    pub fn merge_toml(&mut self, text: &str) -> Result<(), String> {
        let part: PartialGridLimits = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(v) = part.max_grids {
            self.max_grids = v;
        }
        if let Some(v) = part.max_blocks_per_grid {
            self.max_blocks_per_grid = v;
        }
        if let Some(v) = part.physics_ms_per_tick {
            if !(v.is_finite() && v >= 0.0) {
                return Err("physics_ms_per_tick must be ≥ 0".into());
            }
            self.physics_ms_per_tick = v;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_files_override_single_values() {
        let mut l = GridLimits::default();
        l.merge_toml("max_grids = 8").expect("valid");
        l.merge_toml("physics_ms_per_tick = 1.5").expect("valid");
        assert_eq!(l.max_grids, 8);
        assert_eq!(l.physics_ms_per_tick, 1.5);
        assert_eq!(l.max_blocks_per_grid, 32_768);
        assert!(l.merge_toml("physics_ms_per_tick = -1.0").is_err());
        assert!(l.merge_toml("max_ships = 1").is_err());
    }

    #[test]
    fn core_file_parses() {
        let text = include_str!("../../../../mods/core/data/grids/limits.toml");
        let mut l = GridLimits::default();
        l.merge_toml(text).expect("core limits parse");
        assert_eq!(l, GridLimits::default());
    }
}
