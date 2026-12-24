//! Block textures for the renderer: per face, from the player's own
//! installation when available (T1-14), otherwise our fallback textures.
//!
//! Block files name textures per face (`textures = { all | top | bottom |
//! side | north | south | east | west | side_overlay = "ns:path" }`) and
//! optional tints for gray textures (`tint = { <face> = "grass" | "foliage" |
//! "water" }`).

use std::collections::HashMap;
use std::path::Path;

use assets::local_install::{overlay, resize, tint};

use crate::packs::TextureSource;
use assets::{FALLBACK_KEYS, Rgba8Image, TextureSet, fallback_key, fallback_texture};
use world::{BlockStateId, Registry};

/// Smallest edge of block textures (fallback textures are 16×16).
pub const TEXTURE_SIZE: u32 = 16;

/// Bit of a layer table entry where the biome tint kind starts (T1-46):
/// bits 0–27 are the texture layer, bits 28–29 the kind.
pub const TINT_SHIFT: u32 = 28;
/// The layer bits of a layer table entry.
pub const LAYER_MASK: u32 = (1 << TINT_SHIFT) - 1;
/// Tint kind: none (the texture as stored).
pub const TINT_NONE: u32 = 0;
/// Tint kind: the whole texture takes the grass tint of its biome.
pub const TINT_GRASS: u32 = 1;
/// Tint kind: the whole texture takes the foliage tint of its biome.
pub const TINT_FOLIAGE: u32 = 2;
/// Tint kind: only the side overlay takes the grass tint; the texel's alpha
/// carries the overlay's coverage (255 none … 128 full).
pub const TINT_GRASS_OVERLAY: u32 = 3;

/// The texture layer of a layer table entry.
#[must_use]
pub fn layer_of(entry: u32) -> u32 {
    entry & LAYER_MASK
}

/// The biome tint kind of a layer table entry.
#[must_use]
pub fn tint_of(entry: u32) -> u32 {
    entry >> TINT_SHIFT
}

/// The biome tint kind of a tint name (`None`: a fixed tint baked in).
fn biome_tint_kind(name: &str) -> Option<u32> {
    match name {
        "grass" => Some(TINT_GRASS),
        "foliage" => Some(TINT_FOLIAGE),
        _ => None,
    }
}

/// A texel as the shader shows it with the default biome tints (the
/// renderer's atlas before any column arrives): for far-LOD colors and
/// hotbar icons. Multiplies in sRGB bytes, as tints were baked before T1-46.
#[must_use]
pub fn default_tinted(kind: u32, p: [u8; 4]) -> [u8; 4] {
    let m = |c: u8, t: u8| ((u16::from(c) * u16::from(t)) / 255) as u8;
    let (tint, mask) = match kind {
        TINT_GRASS => (render::terrain::renderer::DEFAULT_GRASS_TINT, 255),
        TINT_FOLIAGE => (render::terrain::renderer::DEFAULT_FOLIAGE_TINT, 255),
        TINT_GRASS_OVERLAY => (
            render::terrain::renderer::DEFAULT_GRASS_TINT,
            (u16::from(255 - p[3]) * 255 / 127).min(255),
        ),
        _ => return p,
    };
    let mut out = p;
    for c in 0..3 {
        let t = u16::from(m(p[c], tint[c]));
        out[c] = ((t * mask + u16::from(p[c]) * (255 - mask)) / 255) as u8;
    }
    if kind == TINT_GRASS_OVERLAY {
        out[3] = 255;
    }
    out
}

/// Fixed tint colors (water; grass and foliage only for overlays of other
/// kinds, biome tints are applied in the shader since T1-46).
fn tint_color(name: &str) -> Option<[u8; 3]> {
    match name {
        "grass" => Some([145, 189, 89]),
        "foliage" => Some([119, 171, 47]),
        "water" => Some([63, 118, 228]),
        _ => None,
    }
}

/// One face's texture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaceTexture {
    /// Texture reference (`namespace:path`).
    pub reference: Option<String>,
    /// Tint name.
    pub tint: Option<String>,
    /// Overlay drawn over side faces (grass), with its tint.
    pub overlay: Option<(String, Option<String>)>,
}

/// Faces in mesh order: Up, Down, +X (east), −X (west), +Z (south), −Z (north).
pub type BlockFaces = [FaceTexture; 6];

const FACE_NAMES: [[&str; 2]; 6] = [
    ["top", "up"],
    ["bottom", "down"],
    ["east", "side"],
    ["west", "side"],
    ["south", "side"],
    ["north", "side"],
];

/// [`read_block_faces`] of every mod of a build (ADR-0017).
#[must_use]
pub fn read_mod_faces(mods: &world::ModSet) -> HashMap<String, BlockFaces> {
    let mut out = HashMap::new();
    for (_, dir) in mods.block_dirs() {
        out.extend(read_block_faces(&dir));
    }
    out
}

/// Reads the `textures` and `tint` tables of every block file in `blocks_dir`.
#[must_use]
pub fn read_block_faces(blocks_dir: &Path) -> HashMap<String, BlockFaces> {
    let mut out = HashMap::new();
    for e in std::fs::read_dir(blocks_dir)
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let Ok(t) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(id) = t.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let get = |table: &str, key: &str| {
            t.get(table)
                .and_then(|v| v.as_table())
                .and_then(|m| m.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        };
        let pick = |table: &str, names: [&str; 2]| {
            get(table, names[0])
                .or_else(|| get(table, names[1]))
                .or_else(|| get(table, "all"))
        };
        let faces: BlockFaces = std::array::from_fn(|f| {
            let horizontal = f >= 2;
            FaceTexture {
                reference: pick("textures", FACE_NAMES[f]),
                tint: pick("tint", FACE_NAMES[f]),
                overlay: horizontal
                    .then(|| get("textures", "side_overlay"))
                    .flatten()
                    .map(|o| (o, get("tint", "side_overlay"))),
            }
        });
        out.insert(id.to_owned(), faces);
    }
    out
}

/// What the renderer gets.
pub struct BlockTextures {
    /// Texture arrays (one array; all layers `size`).
    pub set: TextureSet,
    /// `state * 6 + face` → layer.
    pub layer_table: Vec<u32>,
    /// Faces taken from each source, in the order given to [`build`].
    pub per_source: Vec<usize>,
    /// Faces drawn with our fallback textures.
    pub fallback: usize,
    /// Edge of every layer (the largest texture found, power of two, 16–256).
    pub size: u32,
}

/// Far-LOD colors of a block state (T1-28, T1-33): its top face's and its
/// side faces' average, RGBA8 (`r` in the low byte, sRGB like the texels).
/// The alpha byte is the far material of that face (T1-44): the layer of
/// [`LodMaterials`] with its texture's detail, or [`NO_MATERIAL`].
pub type LodColors = [u32; 2];

/// The far material of a face without one.
pub const NO_MATERIAL: u8 = 255;

/// The texture detail of the faces the far LOD draws (T1-44), one layer per
/// material: each texel is its linear-light color over the texture's mean,
/// with 1 stored as 128, so the far shader multiplies the face's own color
/// (tint and shade included) by it, and the coarsest mip leaves it as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LodMaterials {
    /// Edge of mip 0.
    pub size: u32,
    /// Number of materials.
    pub layers: u32,
    /// Mip levels, layer after layer, RGBA8 (linear, not sRGB).
    pub levels: Vec<Vec<u8>>,
}

/// The detail mips of one `edge`×`edge` sRGB layer, appended to `levels`.
fn push_material(px: &[u8], edge: usize, levels: &mut [Vec<u8>]) {
    let mut sum = [0f32; 3];
    let mut weight = 0.0;
    for p in px.chunks_exact(4) {
        let a = f32::from(p[3]) / 255.0;
        for c in 0..3 {
            sum[c] += srgb_to_linear(f32::from(p[c]) / 255.0) * a;
        }
        weight += a;
    }
    let mean = sum.map(|s| if weight > 0.0 { s / weight } else { 0.0 });
    // Holes of cut-out textures keep the face's color.
    let mut ratios: Vec<[f32; 3]> = px
        .chunks_exact(4)
        .map(|p| {
            std::array::from_fn(|c| {
                if p[3] < 128 || mean[c] <= 1e-4 {
                    1.0
                } else {
                    srgb_to_linear(f32::from(p[c]) / 255.0) / mean[c]
                }
            })
        })
        .collect();
    let mut edge = edge;
    for level in levels {
        for r in &ratios {
            level.extend(r.map(|v| (v * 128.0).round().clamp(0.0, 255.0) as u8));
            level.push(255);
        }
        if edge == 1 {
            break;
        }
        let half = edge / 2;
        ratios = (0..half * half)
            .map(|i| {
                let at = (i / half) * 2 * edge + (i % half) * 2;
                std::array::from_fn(|c| {
                    [at, at + 1, at + edge, at + edge + 1]
                        .iter()
                        .map(|&k| ratios[k][c])
                        .sum::<f32>()
                        / 4.0
                })
            })
            .collect();
        edge = half;
    }
}

const GRAY: LodColors = [0xff80_8080; 2];

/// The far-LOD colors of every block state, from its textures: the top
/// face (+Y) for a sample's top, the four sides for its walls. Each is the
/// average over a 16 × 16 mip (or the smallest there is) taken in linear
/// light and weighted by alpha, so cut-out leaves are their leaves' color,
/// not darkened by the holes, and dark and light texels mix as the eye sees
/// them from afar. States without a texture are mid gray.
#[must_use]
pub fn lod_colors(textures: &BlockTextures, states: usize) -> Vec<LodColors> {
    lod_materials(textures, states).0
}

/// [`lod_colors`] together with the materials their alpha bytes name
/// (T1-44). Faces sharing a texture share a material; past 255 textures the
/// rest are drawn in their flat color.
#[must_use]
pub fn lod_materials(textures: &BlockTextures, states: usize) -> (Vec<LodColors>, LodMaterials) {
    let flat = || (vec![GRAY; states], LodMaterials::default());
    let Some(array) = textures.set.arrays().first() else {
        return flat();
    };
    let layers = array.layers().max(1);
    // The finest level of at most 16 × 16 texels per layer.
    let Some(level) = array
        .levels()
        .iter()
        .find(|l| l.len() / layers <= 16 * 16 * 4)
        .or_else(|| array.levels().last())
    else {
        return flat();
    };
    let per_layer = level.len() / layers;
    let to_linear: Vec<f32> = (0..=255u8)
        .map(|v| srgb_to_linear(f32::from(v) / 255.0))
        .collect();
    // Alpha-weighted linear sums per face layer.
    let sums = |entry: u32, acc: &mut [f32; 4]| {
        let start = layer_of(entry) as usize * per_layer;
        if let Some(px) = level.get(start..start + per_layer) {
            for p in px.chunks_exact(4) {
                let p = default_tinted(tint_of(entry), [p[0], p[1], p[2], p[3]]);
                let a = f32::from(p[3]) / 255.0;
                for c in 0..3 {
                    acc[c] += to_linear[usize::from(p[c])] * a;
                }
                acc[3] += a;
            }
        }
    };
    let color = |acc: [f32; 4]| -> Option<u32> {
        (acc[3] > 0.0).then(|| {
            let c = |i: usize| (linear_to_srgb(acc[i] / acc[3]) * 255.0).round() as u32;
            c(0) | c(1) << 8 | c(2) << 16 | 0xff00_0000
        })
    };
    // Materials use the same level and the mips below it.
    let edge = (per_layer / 4).isqrt();
    let mips = edge.max(1).ilog2() as usize + 1;
    let mut materials = LodMaterials {
        size: edge as u32,
        layers: 0,
        levels: vec![Vec::new(); mips],
    };
    let mut ids: std::collections::HashMap<u32, u8> = std::collections::HashMap::new();
    let mut material = |entry: u32| -> u8 {
        let layer = layer_of(entry);
        if let Some(&id) = ids.get(&layer) {
            return id;
        }
        let start = layer as usize * per_layer;
        let id = u8::try_from(materials.layers).unwrap_or(NO_MATERIAL);
        match level.get(start..start + per_layer) {
            Some(px) if id != NO_MATERIAL && edge.is_power_of_two() => {
                push_material(px, edge, &mut materials.levels);
                materials.layers += 1;
                ids.insert(layer, id);
                id
            }
            _ => NO_MATERIAL,
        }
    };
    let with = |color: u32, id: u8| (color & 0x00ff_ffff) | u32::from(id) << 24;
    let colors = (0..states)
        .map(|s| {
            let Some(faces) = textures.layer_table.get(s * 6..s * 6 + 6) else {
                return GRAY;
            };
            let mut top = [0f32; 4];
            sums(faces[0], &mut top);
            let mut side = [0f32; 4];
            for &l in &faces[2..6] {
                sums(l, &mut side);
            }
            let Some(top) = color(top) else {
                return GRAY;
            };
            match color(side) {
                Some(side) => [
                    with(top, material(faces[0])),
                    with(side, material(faces[2])),
                ],
                None => [with(top, material(faces[0])); 2],
            }
        })
        .collect();
    (colors, materials)
}

/// Edge of a hotbar icon in pixels (T1-49).
pub const ICON_SIZE: usize = 32;

/// A hotbar icon of block state `state` (T1-49): RGBA8, unpremultiplied,
/// [`ICON_SIZE`]² pixels, row by row. A cube seen from above at the classic
/// isometric angle: the top face (+Y), the south face (+Z) on the left and
/// the east face (+X) on the right, shaded as the terrain shades them
/// (1.0, 0.8, 0.6). With `flat` (blocks without a full-cube shape, such as a
/// torch or a plant) the side texture is drawn flat instead. Texels
/// come from the 16 × 16 mip (or the smallest there is). `None` without
/// textures.
#[must_use]
pub fn block_icon(textures: &BlockTextures, state: usize, flat: bool) -> Option<Vec<u8>> {
    let array = textures.set.arrays().first()?;
    let layers = array.layers().max(1);
    let level = array
        .levels()
        .iter()
        .find(|l| l.len() / layers <= 16 * 16 * 4)
        .or_else(|| array.levels().last())?;
    let per_layer = level.len() / layers;
    let edge = ((per_layer / 4) as f64).sqrt() as usize;
    if edge == 0 {
        return None;
    }
    let faces = textures.layer_table.get(state * 6..state * 6 + 6)?;
    let texel = |entry: u32, u: f32, v: f32| -> [u8; 4] {
        let x = ((u * edge as f32) as usize).min(edge - 1);
        let y = ((v * edge as f32) as usize).min(edge - 1);
        let i = layer_of(entry) as usize * per_layer + (y * edge + x) * 4;
        level.get(i..i + 4).map_or([0; 4], |p| {
            default_tinted(tint_of(entry), [p[0], p[1], p[2], p[3]])
        })
    };
    let n = ICON_SIZE;
    let mut out = vec![0u8; n * n * 4];
    if flat {
        // Not a cube: the side texture, flat.
        for y in 0..n {
            for x in 0..n {
                let t = texel(
                    faces[4],
                    (x as f32 + 0.5) / n as f32,
                    (y as f32 + 0.5) / n as f32,
                );
                out[(y * n + x) * 4..(y * n + x) * 4 + 4].copy_from_slice(&t);
            }
        }
        return Some(out);
    }
    let s = n as f32;
    // (layer, shade, origin, axis u, axis v) in icon pixels.
    let parts = [
        (
            faces[0],
            1.0,
            (0.0, s / 4.0),
            (s / 2.0, -s / 4.0),
            (s / 2.0, s / 4.0),
        ),
        (
            faces[4],
            0.8,
            (0.0, s / 4.0),
            (s / 2.0, s / 4.0),
            (0.0, s / 2.0),
        ),
        (
            faces[2],
            0.6,
            (s / 2.0, s / 2.0),
            (s / 2.0, -s / 4.0),
            (0.0, s / 2.0),
        ),
    ];
    for y in 0..n {
        for x in 0..n {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            for &(layer, shade, (ox, oy), (ax, ay), (bx, by)) in &parts {
                // Solve origin + u·a + v·b = p.
                let det = ax * by - ay * bx;
                let (dx, dy) = (px - ox, py - oy);
                let u = (dx * by - dy * bx) / det;
                let v = (ax * dy - ay * dx) / det;
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                    continue;
                }
                let t = texel(layer, u, v);
                if t[3] < 128 {
                    break;
                }
                let px = &mut out[(y * n + x) * 4..(y * n + x) * 4 + 4];
                for c in 0..3 {
                    px[c] = (f32::from(t[c]) * shade).round() as u8;
                }
                px[3] = 255;
                break;
            }
        }
    }
    Some(out)
}

/// Stores the overlay's coverage in the alpha of an opaque composited side
/// texture (T1-46): 255 where the overlay is absent, down to 128 where it
/// fully covers, so the opaque pass (alpha test at 0.5) still draws it.
fn overlay_mask(mixed: &Rgba8Image, top: &Rgba8Image) -> Rgba8Image {
    let px = mixed
        .pixels()
        .iter()
        .zip(top.pixels())
        .map(|(m, t)| {
            if m[3] < 255 {
                return *m;
            }
            let a = 255 - (u16::from(t[3]) * 127 / 255) as u8;
            [m[0], m[1], m[2], a]
        })
        .collect();
    Rgba8Image::from_pixels(mixed.width(), mixed.height(), px).unwrap_or_else(|| mixed.clone())
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Builds every state's six face textures. `sources` are searched in order
/// (resource packs top first, then the player's own installation); a face
/// none of them has uses the block's fallback texture. Tints and the side
/// overlay apply to whatever source the texture came from. All layers are
/// scaled (nearest) to the largest texture found, so HD packs keep detail.
#[must_use]
pub fn build(
    registry: &Registry,
    faces: &HashMap<String, BlockFaces>,
    sources: &mut [&mut dyn TextureSource],
) -> BlockTextures {
    let mut cache: HashMap<String, Option<(usize, Rgba8Image)>> = HashMap::new();
    let mut find = |sources: &mut [&mut dyn TextureSource], r: &str| {
        cache
            .entry(r.to_owned())
            .or_insert_with(|| {
                sources
                    .iter_mut()
                    .enumerate()
                    .find_map(|(i, s)| s.texture(r).map(|img| (i, img)))
            })
            .clone()
    };
    // Resolve every face first (to know the largest size).
    struct Resolved {
        key: String,
        base: Option<(usize, Rgba8Image)>,
        tint: Option<[u8; 3]>,
        overlay: Option<(Rgba8Image, Option<[u8; 3]>)>,
        /// Biome tint kind (T1-46): the texture stays gray where it applies.
        kind: u32,
        fallback: &'static str,
    }
    let mut resolved = Vec::with_capacity(registry.len() * 6);
    for i in 0..registry.len() as u16 {
        let name = registry.name(BlockStateId(i)).unwrap_or("missing");
        let block = name.split('[').next().unwrap_or(name);
        let key = fallback_key(block);
        let fallback = FALLBACK_KEYS
            .iter()
            .copied()
            .find(|k| *k == key)
            .unwrap_or("missing");
        let default = BlockFaces::default();
        for face in faces.get(block).unwrap_or(&default) {
            let base = face.reference.as_deref().and_then(|r| find(sources, r));
            let overlay = face
                .overlay
                .as_ref()
                .and_then(|(o, t)| find(sources, o).map(|(_, img)| (img, t.as_deref())));
            // A grass-tinted overlay is drawn gray and tinted in the shader
            // through its alpha mask; other overlays keep a baked tint.
            let overlay_grass = overlay.as_ref().is_some_and(|(_, t)| *t == Some("grass"));
            let base_kind = face.tint.as_deref().and_then(biome_tint_kind);
            let kind = match (base_kind, overlay_grass) {
                (Some(k), false) => k,
                (_, true) => TINT_GRASS_OVERLAY,
                (None, false) => TINT_NONE,
            };
            let tint = match kind {
                TINT_GRASS | TINT_FOLIAGE => None,
                _ => face.tint.as_deref().and_then(tint_color),
            };
            let overlay = overlay.map(|(img, t)| {
                let t = if overlay_grass {
                    None
                } else {
                    t.and_then(tint_color)
                };
                (img, t)
            });
            resolved.push(Resolved {
                key: format!("{:?}|{:?}|{:?}", face.reference, face.tint, face.overlay),
                base,
                tint,
                overlay,
                kind,
                fallback,
            });
        }
    }
    let largest = resolved
        .iter()
        .filter_map(|r| r.base.as_ref().map(|(_, img)| img.width()))
        .max()
        .unwrap_or(TEXTURE_SIZE);
    let size = largest.clamp(TEXTURE_SIZE, 256).next_power_of_two();
    let mut set = TextureSet::new();
    let mut layer_table = Vec::with_capacity(resolved.len());
    let mut per_source = vec![0; sources.len()];
    let mut fallback = 0;
    for r in resolved {
        let fallback_used = r.base.is_none();
        let loc = match r.base {
            Some((src, img)) => {
                per_source[src] += 1;
                set.require(&format!("{src}:{}", r.key), || {
                    let mut img = resize(&img, size);
                    if let Some(c) = r.tint {
                        img = tint(&img, c);
                    }
                    if let Some((top, t)) = &r.overlay {
                        let mut top = resize(top, size);
                        if let Some(c) = t {
                            top = tint(&top, *c);
                        }
                        let mixed = overlay(&img, &top);
                        img = if r.kind == TINT_GRASS_OVERLAY {
                            overlay_mask(&mixed, &top)
                        } else {
                            mixed
                        };
                    }
                    img
                })
            }
            None => {
                fallback += 1;
                set.require(&format!("fallback:{}", r.fallback), || {
                    resize(&fallback_texture(r.fallback), size)
                })
            }
        };
        // A fallback texture is drawn as it is (it has no gray layer).
        let kind = if fallback_used { TINT_NONE } else { r.kind };
        layer_table.push(loc.map_or(0, |l| u32::from(l.layer)) | kind << TINT_SHIFT);
    }
    BlockTextures {
        set,
        layer_table,
        per_source,
        fallback,
        size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn data() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mods/core/data/blocks")
    }

    #[test]
    fn grass_has_top_side_and_bottom() {
        let f = read_block_faces(&data());
        let g = &f["core:grass_block"];
        assert_eq!(
            g[0].reference.as_deref(),
            Some("minecraft:block/grass_block_top")
        );
        assert_eq!(g[0].tint.as_deref(), Some("grass"));
        assert_eq!(g[1].reference.as_deref(), Some("minecraft:block/dirt"));
        assert_eq!(
            g[2].reference.as_deref(),
            Some("minecraft:block/grass_block_side")
        );
        assert!(g[2].overlay.is_some() && g[0].overlay.is_none());
        assert_eq!(
            f["core:stone"][4].reference.as_deref(),
            Some("minecraft:block/stone")
        );
    }

    #[test]
    fn without_an_installation_everything_falls_back() {
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        let b = mods.registry_builder().expect("blocks");
        let reg = b.build().expect("registry");
        let t = build(&reg, &read_mod_faces(&mods), &mut []);
        assert_eq!(t.per_source.len(), 0);
        assert_eq!(t.size, 16);
        assert_eq!(t.layer_table.len(), reg.len() * 6);
        assert_eq!(t.set.arrays().len(), 1, "one 16x16 array");
    }

    /// LOD colors: opaque for every textured state, linear-light averages
    /// (a black and white checker is the sRGB of 50 % gray, not 128), and
    /// the same for a uniform texture whatever the mip.
    #[test]
    fn lod_colors_average_in_linear_light() {
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        let reg = mods
            .registry_builder()
            .expect("blocks")
            .build()
            .expect("registry");
        let t = build(&reg, &read_mod_faces(&mods), &mut []);
        let colors = lod_colors(&t, reg.len());
        assert_eq!(colors.len(), reg.len());
        // T1-44: the alpha byte names a material that exists, or none.
        let (same, materials) = lod_materials(&t, reg.len());
        assert_eq!(same, colors);
        assert!(materials.layers > 0 && materials.size.is_power_of_two());
        assert!(colors.iter().flatten().all(|&c| {
            let id = c >> 24;
            id < materials.layers || id == u32::from(NO_MATERIAL)
        }));
        let layers = materials.layers as usize;
        for (mip, level) in materials.levels.iter().enumerate() {
            let edge = (materials.size >> mip) as usize;
            assert_eq!(level.len(), layers * edge * edge * 4, "mip {mip}");
        }
        // The coarsest mip is the mean: a ratio of 1.
        let last = materials.levels.last().expect("mips");
        assert!(
            last.chunks_exact(4)
                .all(|p| p[..3].iter().all(|&v| v.abs_diff(128) <= 6))
        );
        let mut levels = vec![Vec::new(); 2];
        let (dark, light) = ([0u8, 0, 0, 255], [255u8, 255, 255, 255]);
        push_material(&[dark, light, light, dark].concat(), 2, &mut levels);
        assert_eq!(levels[0][..4], [0, 0, 0, 255]);
        assert_eq!(
            levels[0][4..8],
            [255, 255, 255, 255],
            "2× the mean, clamped"
        );
        assert_eq!(levels[1], [128, 128, 128, 255]);
        let mid = (linear_to_srgb(0.5) * 255.0).round();
        assert!((mid - 188.0).abs() <= 1.0, "{mid}");
        for v in [0.0, 0.2, 0.5, 1.0] {
            assert!((linear_to_srgb(srgb_to_linear(v)) - v).abs() < 1e-4);
        }
    }

    /// Icons: a cube block fills the isometric outline (opaque faces,
    /// transparent corners, three shades); a torch is drawn flat.
    #[test]
    fn block_icons_are_isometric_cubes_or_flat_sprites() {
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        let reg = mods
            .registry_builder()
            .expect("blocks")
            .build()
            .expect("registry");
        let t = build(&reg, &read_mod_faces(&mods), &mut []);
        let n = ICON_SIZE;
        let at = |icon: &[u8], x: usize, y: usize| {
            let i = (y * n + x) * 4;
            [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
        };
        let stone = reg.state_id("core:stone").expect("stone");
        let icon = block_icon(&t, usize::from(stone.0), false).expect("icon");
        assert_eq!(icon.len(), n * n * 4);
        assert_eq!(at(&icon, 0, 0)[3], 0, "corner outside the cube");
        assert_eq!(at(&icon, n - 1, 0)[3], 0);
        assert_eq!(at(&icon, n / 2, n / 4)[3], 255, "top face");
        assert_eq!(at(&icon, n / 4, n * 3 / 4)[3], 255, "left face");
        assert_eq!(at(&icon, n * 3 / 4, n * 3 / 4)[3], 255, "right face");
        let lum = |p: [u8; 4]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
        let mean = |x0: usize, y0: usize| {
            (0..4)
                .map(|d| lum(at(&icon, x0 + d % 2, y0 + d / 2)))
                .sum::<u32>()
        };
        assert!(
            mean(n / 2, n / 4) > mean(n * 3 / 4, n * 3 / 4),
            "the right face is darker than the top"
        );
        let torch = reg.state_id("core:torch").expect("torch");
        let icon = block_icon(&t, usize::from(torch.0), true).expect("icon");
        let opaque = icon.chunks_exact(4).filter(|p| p[3] >= 128).count();
        assert!(
            opaque > 0 && opaque < n * n / 2,
            "a flat sprite, {opaque} opaque pixels"
        );
    }

    /// T1-46: with a texture source, grass and leaves are stored gray with
    /// their biome tint kind in the layer table; the grass side keeps its dirt
    /// and marks the overlay in alpha; far-LOD colors and icons still show the
    /// default tint.
    #[test]
    fn biome_tinted_faces_are_stored_gray_with_their_kind() {
        struct Gray;
        impl crate::packs::TextureSource for Gray {
            fn texture(&mut self, reference: &str) -> Option<Rgba8Image> {
                let px = if reference.ends_with("_overlay") {
                    // Overlay on the top half only.
                    (0..256)
                        .map(|i| {
                            if i < 128 {
                                [200, 200, 200, 255]
                            } else {
                                [0; 4]
                            }
                        })
                        .collect()
                } else if reference.ends_with("dirt") || reference.ends_with("grass_block_side") {
                    vec![[120, 80, 40, 255]; 256]
                } else {
                    vec![[200, 200, 200, 255]; 256]
                };
                Rgba8Image::from_pixels(16, 16, px)
            }
        }
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        let reg = mods
            .registry_builder()
            .expect("blocks")
            .build()
            .expect("registry");
        let mut gray = Gray;
        let mut sources: [&mut dyn crate::packs::TextureSource; 1] = [&mut gray];
        let t = build(&reg, &read_mod_faces(&mods), &mut sources);
        let grass = usize::from(reg.state_id("core:grass_block").expect("grass").0);
        let stone = usize::from(reg.state_id("core:stone").expect("stone").0);
        let faces = &t.layer_table[grass * 6..grass * 6 + 6];
        assert_eq!(tint_of(faces[0]), TINT_GRASS, "top");
        assert_eq!(tint_of(faces[1]), TINT_NONE, "bottom is dirt");
        assert_eq!(tint_of(faces[2]), TINT_GRASS_OVERLAY, "side");
        assert_eq!(tint_of(t.layer_table[stone * 6]), TINT_NONE);
        let level = &t.set.arrays()[0].levels()[0];
        let texel = |entry: u32, i: usize| {
            let at = layer_of(entry) as usize * 16 * 16 * 4 + i * 4;
            [level[at], level[at + 1], level[at + 2], level[at + 3]]
        };
        assert_eq!(texel(faces[0], 0), [200, 200, 200, 255], "top stored gray");
        assert_eq!(
            texel(faces[2], 0),
            [200, 200, 200, 128],
            "overlay: gray, full mask"
        );
        assert_eq!(
            texel(faces[2], 200),
            [120, 80, 40, 255],
            "dirt: untouched, no mask"
        );
        // The CPU view with the default tint.
        let g = render::terrain::renderer::DEFAULT_GRASS_TINT;
        let shown = default_tinted(TINT_GRASS_OVERLAY, texel(faces[2], 0));
        assert_eq!(shown[3], 255);
        assert_eq!(u32::from(shown[1]), u32::from(g[1]) * 200 / 255);
        assert_eq!(
            default_tinted(TINT_GRASS_OVERLAY, texel(faces[2], 200)),
            [120, 80, 40, 255]
        );
        if let Some(leaves) = reg.state_id("core:oak_leaves") {
            let e = t.layer_table[usize::from(leaves.0) * 6];
            assert_eq!(tint_of(e), TINT_FOLIAGE);
        }
        let lod = lod_colors(&t, reg.len());
        let top = lod[grass][0];
        assert_eq!(
            (top & 0xff, (top >> 8) & 0xff),
            (u32::from(g[0]) * 200 / 255, u32::from(g[1]) * 200 / 255),
            "LOD top is the default-tinted gray"
        );
    }
}
