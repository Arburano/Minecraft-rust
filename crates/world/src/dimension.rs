//! Dimension definitions (T4-02, `docs/architecture/dimensions.md`): what a
//! world module declares about each world it adds — generator file, height,
//! sky, physics. Loaded from the build's mods; the dimension's generation
//! file comes from the module that fills its `worldgen:<id>` slot.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

use crate::WorldBounds;
use crate::modset::{ModSet, worldgen_slot};

/// The dimension every build starts players in.
pub const OVERWORLD: &str = "overworld";

/// How the sky is drawn (the renderer's choice; the engine only passes it on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sky {
    /// Sun, moon and a day-night cycle.
    #[default]
    DayNight,
    /// No sky (caves, the nether).
    None,
    /// A fixed light (the end, space).
    Fixed,
}

/// Physics of a dimension.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DimensionPhysics {
    /// m/s², for grids and other rigid bodies.
    pub gravity: [f64; 3],
    /// Multiplies the movement profile's gravity (0.38 for a Mars-like planet).
    pub player_gravity_scale: f64,
    /// Air pressure at the sea level; 0 is vacuum.
    pub pressure: f64,
    /// Pressure by altitude: `[y, pressure]` points (empty: constant).
    pub pressure_by_altitude: Vec<[f64; 2]>,
    /// Flat drag on all motion.
    pub drag: f64,
    /// For buoyancy of grids.
    pub fluid_density: f64,
    /// Point gravity sources (planets, moons) in a space dimension (T4-07):
    /// `[[physics.sources]]`. Added to `gravity`.
    pub sources: Vec<GravitySource>,
}

/// A planet's pull in a space dimension (T4-07): towards `center`,
/// `surface_gravity` at `radius`, falling with the square of the distance
/// outside it and linearly to zero inside it (a uniform ball).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GravitySource {
    /// Center, in blocks.
    pub center: [f64; 3],
    /// Radius, in blocks.
    pub radius: f64,
    /// Gravity at the radius, m/s².
    pub surface_gravity: f64,
}

impl GravitySource {
    /// The pull of this source at `pos` (m/s²).
    #[must_use]
    pub fn at(&self, pos: [f64; 3]) -> [f64; 3] {
        let d = [
            self.center[0] - pos[0],
            self.center[1] - pos[1],
            self.center[2] - pos[2],
        ];
        let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if r <= f64::EPSILON {
            return [0.0; 3];
        }
        let g = if r < self.radius {
            self.surface_gravity * r / self.radius
        } else {
            let q = self.radius / r;
            self.surface_gravity * (q * q)
        };
        [d[0] / r * g, d[1] / r * g, d[2] / r * g]
    }
}

/// An approach zone (T4-07): a body whose center enters the box
/// `min..max` (blocks) travels to dimension `to`, arriving with its center
/// at `at`, keeping its velocity and orientation. `[[transition]]`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    /// Lowest corner, blocks.
    pub min: [f64; 3],
    /// Highest corner, blocks.
    pub max: [f64; 3],
    /// Target dimension id.
    pub to: String,
    /// Arrival position in the target, blocks; must lie outside the
    /// target's own transitions.
    pub at: [f64; 3],
}

impl Transition {
    /// Whether `pos` lies in the zone.
    #[must_use]
    pub fn contains(&self, pos: [f64; 3]) -> bool {
        (0..3).all(|i| pos[i] >= self.min[i] && pos[i] < self.max[i])
    }
}

impl Default for DimensionPhysics {
    fn default() -> Self {
        Self {
            gravity: [0.0, -9.8, 0.0],
            player_gravity_scale: 1.0,
            pressure: 1.0,
            pressure_by_altitude: Vec::new(),
            drag: 0.09,
            fluid_density: 1.0,
            sources: Vec::new(),
        }
    }
}

impl DimensionPhysics {
    /// Gravity at `pos` (m/s²): the uniform part plus every source.
    #[must_use]
    pub fn gravity_at(&self, pos: [f64; 3]) -> [f64; 3] {
        let mut g = self.gravity;
        for s in &self.sources {
            let a = s.at(pos);
            for i in 0..3 {
                g[i] += a[i];
            }
        }
        g
    }

    /// Air pressure at height `y` (piecewise linear between the points, flat
    /// beyond them; the sea-level value without points).
    #[must_use]
    pub fn pressure_at(&self, y: f64) -> f64 {
        let p = &self.pressure_by_altitude;
        let Some(first) = p.first() else {
            return self.pressure;
        };
        let i = p.partition_point(|q| q[0] <= y);
        if i == 0 {
            return first[1];
        }
        if i == p.len() {
            return p[p.len() - 1][1];
        }
        let ([x0, y0], [x1, y1]) = (p[i - 1], p[i]);
        y0 + (y1 - y0) * (y - x0) / (x1 - x0).max(f64::MIN_POSITIVE)
    }
}

/// `data/dimensions/<id>.toml`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionDef {
    /// Id (`[a-z0-9_]`), also the storage folder name.
    pub id: String,
    /// The generation file under the module's `data/`, e.g.
    /// `worldgen/overworld.toml`.
    pub generator: String,
    /// Lowest and highest block y (exclusive top), multiples of 16.
    #[serde(default = "default_height")]
    pub height: [i32; 2],
    /// How the sky is drawn.
    #[serde(default)]
    pub sky: Sky,
    /// Physics.
    #[serde(default)]
    pub physics: DimensionPhysics,
    /// Approach zones into other dimensions (T4-07; capability `space`).
    #[serde(default, rename = "transition")]
    pub transitions: Vec<Transition>,
    /// Present: this is a template for private instances (T4-09; capability
    /// `instances`), and no world of it runs on its own.
    #[serde(default)]
    pub instance: Option<InstanceDef>,
}

/// The `[instance]` table of a dimension definition (T4-09).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstanceDef {
    /// Folder under the defining module's `data/` holding the saved columns
    /// every instance starts from (a dimension's storage folder). Absent:
    /// instances are generated only.
    pub template: Option<String>,
    /// Most live instances of this dimension on a server.
    pub limit: u32,
    /// Seconds an instance stays without players before it is removed.
    pub idle_seconds: u32,
    /// Where players arrive (absent: at their x and z, high above ground).
    pub spawn: Option<[f64; 3]>,
}

impl Default for InstanceDef {
    fn default() -> Self {
        Self {
            template: None,
            limit: 4,
            idle_seconds: 60,
            spawn: None,
        }
    }
}

fn default_height() -> [i32; 2] {
    [-64, 320]
}

/// A dimension definition is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionError(pub String);

impl fmt::Display for DimensionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for DimensionError {}

impl DimensionDef {
    /// Parses and checks a definition.
    pub fn from_toml(source: &str) -> Result<Self, DimensionError> {
        let d: Self = toml::from_str(source).map_err(|e| DimensionError(e.to_string()))?;
        d.check()?;
        Ok(d)
    }

    fn check(&self) -> Result<(), DimensionError> {
        let bad = |m: String| Err(DimensionError(format!("dimension {}: {m}", self.id)));
        if self.id.is_empty()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return bad("id must be [a-z0-9_]".into());
        }
        let [lo, hi] = self.height;
        if lo % 16 != 0 || hi % 16 != 0 || hi <= lo || hi - lo > 4096 {
            return bad("height must be multiples of 16, low < high, at most 4096 blocks".into());
        }
        let p = &self.physics;
        if !(0.0..=100.0).contains(&p.player_gravity_scale) || p.pressure < 0.0 || p.drag < 0.0 {
            return bad("physics values out of range".into());
        }
        if p.pressure_by_altitude
            .windows(2)
            .any(|w| w[1][0] <= w[0][0])
        {
            return bad("pressure_by_altitude heights must increase".into());
        }
        if p.sources.iter().any(|s| {
            !(s.radius > 0.0 && s.radius.is_finite())
                || !(0.0..=1000.0).contains(&s.surface_gravity)
                || s.center.iter().any(|c| !c.is_finite())
        }) {
            return bad("gravity sources need a positive radius and 0..=1000 m/s²".into());
        }
        for t in &self.transitions {
            let finite = t
                .min
                .iter()
                .chain(&t.max)
                .chain(&t.at)
                .all(|c| c.is_finite());
            if !finite || (0..3).any(|i| t.min[i] >= t.max[i]) {
                return bad(format!("transition to {}: min must be below max", t.to));
            }
            if t.to == self.id {
                return bad("a transition must lead to another dimension".into());
            }
        }
        if self.generator.contains("..") || !self.generator.ends_with(".toml") {
            return bad("generator must be a .toml file inside the module".into());
        }
        if let Some(i) = &self.instance {
            if !self.transitions.is_empty() {
                return bad("an instance template cannot have transitions".into());
            }
            if i.limit == 0 {
                return bad("instance limit must be at least 1".into());
            }
            if i.spawn.is_some_and(|p| p.iter().any(|c| !c.is_finite())) {
                return bad("instance spawn must be finite".into());
            }
            if i.template.as_deref().is_some_and(|t| {
                t.is_empty()
                    || t.contains("..")
                    || t.starts_with('/')
                    || t.starts_with('\\')
                    || t.contains(':')
            }) {
                return bad("instance template must be a folder inside the module".into());
            }
        }
        Ok(())
    }

    /// The world bounds of this dimension.
    #[must_use]
    pub fn bounds(&self) -> WorldBounds {
        WorldBounds {
            min_section_y: self.height[0] / 16,
            section_count: ((self.height[1] - self.height[0]) / 16) as u32,
        }
    }

    /// The generation slot of this dimension (`worldgen:<id>`).
    #[must_use]
    pub fn slot(&self) -> String {
        worldgen_slot(&self.id)
    }
}

/// The dimensions of a build: every `data/dimensions/*.toml` of its mods,
/// keyed by id. Each must have a provider for its generation slot; a later
/// mod may not redefine an id (one owner per dimension).
pub fn from_mods(mods: &ModSet) -> Result<BTreeMap<String, DimensionDef>, DimensionError> {
    let mut out: BTreeMap<String, (DimensionDef, String)> = BTreeMap::new();
    for m in mods.mods() {
        let dir = m.data_dir().join("dimensions");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for f in files {
            let text = std::fs::read_to_string(&f)
                .map_err(|e| DimensionError(format!("{}: {e}", f.display())))?;
            let d = DimensionDef::from_toml(&text)
                .map_err(|e| DimensionError(format!("{}: {e}", f.display())))?;
            if let Some((_, other)) = out.get(&d.id) {
                return Err(DimensionError(format!(
                    "dimension {} is defined by both {other} and {}",
                    d.id, m.id
                )));
            }
            out.insert(d.id.clone(), (d, m.id.clone()));
        }
    }
    // Transitions lead to dimensions of the build, and arrive outside the
    // target's own zones (no ping-pong).
    for (id, (d, _)) in &out {
        for t in &d.transitions {
            let Some((target, _)) = out.get(&t.to) else {
                return Err(DimensionError(format!(
                    "dimension {id}: transition to {:?}, which the build does not define",
                    t.to
                )));
            };
            if target.instance.is_some() {
                return Err(DimensionError(format!(
                    "dimension {id}: a transition cannot lead into the instance template {}",
                    t.to
                )));
            }
            if target.transitions.iter().any(|z| z.contains(t.at)) {
                return Err(DimensionError(format!(
                    "dimension {id}: the transition to {} arrives inside one of {}'s own transitions",
                    t.to, t.to
                )));
            }
        }
    }
    for (id, (d, owner)) in &out {
        let Some(provider) = mods.slot(&d.slot()) else {
            return Err(DimensionError(format!(
                "dimension {id} (from {owner}) has no generator: no mod of the build provides {:?}",
                d.slot()
            )));
        };
        if !provider.data_dir().join(&d.generator).is_file() {
            return Err(DimensionError(format!(
                "dimension {id}: {} provides {:?} but has no data/{}",
                provider.id,
                d.slot(),
                d.generator
            )));
        }
    }
    for (id, (d, owner)) in &out {
        let Some(template) = d.instance.as_ref().and_then(|i| i.template.as_deref()) else {
            continue;
        };
        let found = mods
            .mods()
            .iter()
            .any(|m| &m.id == owner && m.data_dir().join(template).is_dir());
        if !found {
            return Err(DimensionError(format!(
                "dimension {id}: {owner} has no folder data/{template}"
            )));
        }
    }
    Ok(out.into_iter().map(|(k, (d, _))| (k, d)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documented_format_parses() {
        let d = DimensionDef::from_toml(
            r#"
id = "overworld"
generator = "worldgen/overworld.toml"
height = [-64, 320]
sky = "day_night"
[physics]
gravity = [0.0, -9.8, 0.0]
player_gravity_scale = 1.0
pressure = 1.0
pressure_by_altitude = [[62, 1.0], [200, 0.6], [320, 0.3]]
drag = 0.09
fluid_density = 1.0
"#,
        )
        .expect("parses");
        assert_eq!(d.bounds(), WorldBounds::default());
        assert_eq!(d.slot(), "worldgen:overworld");
        assert_eq!(d.physics.pressure_at(0.0), 1.0);
        assert!((d.physics.pressure_at(131.0) - 0.8).abs() < 1e-9);
        assert_eq!(d.physics.pressure_at(1000.0), 0.3);
    }

    #[test]
    fn bad_definitions_are_refused() {
        let base = "id = \"mars\"\ngenerator = \"worldgen/mars.toml\"\n";
        assert!(DimensionDef::from_toml(base).is_ok());
        let bad = |extra: &str| DimensionDef::from_toml(&format!("{base}{extra}")).is_err();
        assert!(bad("height = [0, 100]\n"));
        assert!(bad("height = [64, 0]\n"));
        assert!(bad("sky = \"rainbow\"\n"));
        assert!(bad("[physics]\npressure = -1.0\n"));
        assert!(bad(
            "[physics]\npressure_by_altitude = [[10, 1.0], [5, 0.5]]\n"
        ));
        assert!(
            DimensionDef::from_toml("id = \"Mars\"\ngenerator = \"worldgen/m.toml\"\n").is_err()
        );
        assert!(DimensionDef::from_toml("id = \"m\"\ngenerator = \"../x.toml\"\n").is_err());
        // Instance templates (T4-09).
        assert!(bad("[instance]\nlimit = 0\n"));
        assert!(bad("[instance]\ntemplate = \"../x\"\n"));
        assert!(bad("[instance]\ntemplate = \"/x\"\n"));
        assert!(bad(
            "[instance]\n[[transition]]\nmin = [0.0, 0.0, 0.0]\nmax = [1.0, 1.0, 1.0]\nto = \"x\"\nat = [0.0, 0.0, 0.0]\n"
        ));
        let d = DimensionDef::from_toml(&format!("{base}[instance]\n")).expect("ok");
        assert_eq!(d.instance, Some(InstanceDef::default()));
        // Defaults: Earth-like physics.
        let d = DimensionDef::from_toml(base).expect("ok");
        assert_eq!(d.physics, DimensionPhysics::default());
        assert_eq!(d.sky, Sky::DayNight);
    }

    #[test]
    fn gravity_sources_and_transitions_parse_and_pull() {
        let d = DimensionDef::from_toml(
            r#"
id = "space"
generator = "worldgen/space.toml"
sky = "fixed"
[physics]
gravity = [0.0, 0.0, 0.0]
pressure = 0.0
[[physics.sources]]
center = [0.0, 0.0, 1000.0]
radius = 100.0
surface_gravity = 9.8
[[transition]]
min = [-50.0, -50.0, 850.0]
max = [50.0, 50.0, 900.0]
to = "mars"
at = [0.0, 300.0, 0.0]
"#,
        )
        .expect("parses");
        let p = &d.physics;
        // At the surface: 9.8 towards the center; twice the radius: a quarter.
        let at = |z: f64| p.gravity_at([0.0, 0.0, z]);
        assert!((at(900.0)[2] - 9.8).abs() < 1e-9);
        assert!((at(800.0)[2] - 9.8 / 4.0).abs() < 1e-9);
        // Inside: linear to zero at the center; beyond: pulls the other way.
        assert!((at(950.0)[2] - 4.9).abs() < 1e-9);
        assert_eq!(at(1000.0), [0.0; 3]);
        assert!(at(1200.0)[2] < 0.0);
        assert!(d.transitions[0].contains([0.0, 0.0, 860.0]));
        assert!(!d.transitions[0].contains([0.0, 0.0, 900.0]));
        // Refused: an empty zone, a zone into itself, a zero radius.
        let bad = |extra: &str| {
            DimensionDef::from_toml(&format!(
                "id = \"space\"\ngenerator = \"worldgen/space.toml\"\n{extra}"
            ))
            .is_err()
        };
        assert!(bad(
            "[[transition]]\nmin = [0.0, 0.0, 0.0]\nmax = [0.0, 1.0, 1.0]\nto = \"mars\"\nat = [0.0, 0.0, 0.0]\n"
        ));
        assert!(bad(
            "[[transition]]\nmin = [0.0, 0.0, 0.0]\nmax = [1.0, 1.0, 1.0]\nto = \"space\"\nat = [0.0, 0.0, 0.0]\n"
        ));
        assert!(bad(
            "[[physics.sources]]\ncenter = [0.0, 0.0, 0.0]\nradius = 0.0\nsurface_gravity = 1.0\n"
        ));
    }

    #[test]
    fn shipped_builds_define_their_dimensions() {
        for build in ["classic", "classic_plus", "classic_agile"] {
            let mods = crate::modset::source_build(build).expect("build");
            let dims = from_mods(&mods).unwrap_or_else(|e| panic!("{build}: {e}"));
            assert_eq!(dims.keys().collect::<Vec<_>>(), [OVERWORLD], "{build}");
            assert_eq!(dims[OVERWORLD].bounds(), WorldBounds::default());
        }
    }
}
