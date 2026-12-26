//! The code part of `mod.toml` (T3-02, `docs/modding/mod-manifest.md`):
//! `[wasm]`, `[permissions]`, `[budget]`, `[[component]]`, the `side` and the
//! `engine:api` requirement.
//!
//! It is parsed and validated together with the mod set
//! ([`crate::modset::ModSet`]), so a bad manifest fails the build before any
//! code is compiled. Whether a component's imports fit its permissions is
//! checked by the mod host when it links the file.

use std::path::{Component as PathPart, Path};
use std::time::Duration;

use serde::Deserialize;

/// The `engine:api` (WIT package) version this engine provides.
pub const ENGINE_API_VERSION: &str = "0.2.0";

/// The previous version of `engine:api`, whose components still load (the host
/// accepts the current and the previous major; for 0.x the minor is the major).
pub const PREVIOUS_API_VERSION: &str = "0.1.1";

/// Default `[budget] tick_ms`.
pub const DEFAULT_TICK_BUDGET: Duration = Duration::from_micros(500);

/// Default `[budget] memory_mb`.
pub const DEFAULT_MEMORY_MB: u32 = 32;

/// Largest accepted `[budget] tick_ms`.
const MAX_TICK_MS: f64 = 1000.0;
/// Largest accepted `[budget] memory_mb` (a 32-bit linear memory).
const MAX_MEMORY_MB: u32 = 4096;
/// Most `[[component]]` entries a mod may declare.
const MAX_COMPONENTS: usize = 64;

/// Where a mod runs (`[mod] side`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// Only on the server.
    Server,
    /// Only on the client.
    Client,
    /// On both.
    #[default]
    Both,
}

/// `[permissions]`: no entry, no access.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Permissions {
    /// `filesystem = "mod_data"`: the mod's own data folder.
    pub mod_data: bool,
    /// `network = true`.
    pub network: bool,
    /// `commands = true`: may declare chat commands (`engine:api/commands`).
    pub commands: bool,
}

/// `[budget]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModBudget {
    /// Expected time per tick per region (the soft limit).
    pub tick: Duration,
    /// Linear memory limit in MiB.
    pub memory_mb: u32,
}

impl Default for ModBudget {
    fn default() -> Self {
        Self {
            tick: DEFAULT_TICK_BUDGET,
            memory_mb: DEFAULT_MEMORY_MB,
        }
    }
}

/// One `[[component]]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModComponent {
    /// `<mod id>:<name>`.
    pub name: String,
    /// Sent to clients.
    pub replicate: bool,
    /// Schema description for the handshake hash.
    pub schema: String,
}

/// The code part of a manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModCode {
    /// The `engine:api` requirement (`[mod] api`).
    pub api: Option<String>,
    /// Where the mod runs.
    pub side: Side,
    /// The server component, relative to the mod folder.
    pub server: Option<String>,
    /// The client component, relative to the mod folder.
    pub client: Option<String>,
    /// Granted permissions.
    pub permissions: Permissions,
    /// Time and memory budget.
    pub budget: ModBudget,
    /// Declared components.
    pub components: Vec<ModComponent>,
}

/// `[wasm]` as written.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawWasm {
    server: Option<String>,
    client: Option<String>,
}

/// `[permissions]` as written.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPermissions {
    filesystem: Option<String>,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    commands: bool,
}

/// `[budget]` as written.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawBudget {
    tick_ms: Option<f64>,
    memory_mb: Option<u32>,
}

/// `[[component]]` as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawComponent {
    name: String,
    #[serde(default)]
    replicate: bool,
    #[serde(default)]
    schema: String,
}

/// The raw tables of one manifest.
pub(crate) struct RawCode {
    pub(crate) api: Option<String>,
    pub(crate) side: Side,
    pub(crate) wasm: RawWasm,
    pub(crate) permissions: RawPermissions,
    pub(crate) budget: RawBudget,
    pub(crate) components: Vec<RawComponent>,
}

/// A `.wasm` path must stay inside the mod folder.
fn check_wasm_path(key: &str, path: &str) -> Result<(), String> {
    let p = Path::new(path);
    let inside = !path.is_empty() && p.components().all(|c| matches!(c, PathPart::Normal(_)));
    if !inside || path.contains('\\') || p.extension().is_none_or(|e| e != "wasm") {
        return Err(format!(
            "[wasm] {key} = {path:?} must be a relative .wasm path inside the mod folder"
        ));
    }
    Ok(())
}

/// Validates the code tables of mod `id`; the error names the key.
pub(crate) fn check(id: &str, raw: RawCode) -> Result<ModCode, String> {
    let RawCode {
        api,
        side,
        wasm,
        permissions,
        budget,
        components,
    } = raw;
    if let Some(api) = &api
        && !crate::modset::version_matches(api, ENGINE_API_VERSION)
        && !crate::modset::version_matches(api, PREVIOUS_API_VERSION)
    {
        return Err(format!(
            "api = {api:?} is not compatible with this engine's engine:api {ENGINE_API_VERSION} (or {PREVIOUS_API_VERSION})"
        ));
    }
    if (wasm.server.is_some() || wasm.client.is_some()) && api.is_none() {
        return Err("a mod with [wasm] code needs [mod] api".into());
    }
    for (key, path, forbidden) in [
        ("server", &wasm.server, Side::Client),
        ("client", &wasm.client, Side::Server),
    ] {
        let Some(path) = path else { continue };
        if side == forbidden {
            return Err(format!(
                "side = \"{}\" cannot have [wasm] {key}",
                format!("{side:?}").to_lowercase()
            ));
        }
        check_wasm_path(key, path)?;
    }
    let mod_data = match permissions.filesystem.as_deref() {
        None => false,
        Some("mod_data") => true,
        Some(other) => {
            return Err(format!(
                "[permissions] filesystem = {other:?} (only \"mod_data\" exists)"
            ));
        }
    };
    if permissions.network && side == Side::Client {
        return Err("[permissions] network is forbidden for client mods".into());
    }
    let tick = match budget.tick_ms {
        None => DEFAULT_TICK_BUDGET,
        Some(ms) if ms > 0.0 && ms <= MAX_TICK_MS => Duration::from_secs_f64(ms / 1e3),
        Some(ms) => {
            return Err(format!(
                "[budget] tick_ms = {ms} must be more than 0 and at most {MAX_TICK_MS}"
            ));
        }
    };
    let memory_mb = budget.memory_mb.unwrap_or(DEFAULT_MEMORY_MB);
    if !(1..=MAX_MEMORY_MB).contains(&memory_mb) {
        return Err(format!(
            "[budget] memory_mb = {memory_mb} must be 1 to {MAX_MEMORY_MB}"
        ));
    }
    if components.len() > MAX_COMPONENTS {
        return Err(format!("more than {MAX_COMPONENTS} [[component]] entries"));
    }
    let mut checked: Vec<ModComponent> = Vec::with_capacity(components.len());
    for c in components {
        let local = c.name.strip_prefix(id).and_then(|n| n.strip_prefix(':'));
        let valid = local.is_some_and(|n| {
            !n.is_empty()
                && n.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_/".contains(&b))
        });
        if !valid || c.name.len() > 256 {
            return Err(format!(
                "[[component]] name {:?} must be \"{id}:<name>\" ([a-z0-9_/])",
                c.name
            ));
        }
        if checked.iter().any(|o| o.name == c.name) {
            return Err(format!("[[component]] {:?} is declared twice", c.name));
        }
        if c.replicate && side != Side::Both {
            return Err(format!(
                "[[component]] {:?}: replicate = true needs side = \"both\"",
                c.name
            ));
        }
        if c.replicate && c.schema.trim().is_empty() {
            return Err(format!(
                "[[component]] {:?}: a replicated component needs a schema",
                c.name
            ));
        }
        checked.push(ModComponent {
            name: c.name,
            replicate: c.replicate,
            schema: c.schema,
        });
    }
    Ok(ModCode {
        api,
        side,
        server: wasm.server,
        client: wasm.client,
        permissions: Permissions {
            mod_data,
            network: permissions.network,
            commands: permissions.commands,
        },
        budget: ModBudget { tick, memory_mb },
        components: checked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modset::{ModInfo, ModSetError};

    fn read(name: &str, extra_mod: &str, tables: &str) -> Result<ModInfo, ModSetError> {
        let dir = std::env::temp_dir().join(format!("manifest-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let text = format!("[mod]\nid = \"pipes\"\nversion = \"0.1.0\"\n{extra_mod}\n{tables}\n");
        std::fs::write(dir.join("mod.toml"), text).expect("write");
        ModInfo::read(&dir)
    }

    #[test]
    fn the_documented_manifest_parses() {
        let info = read(
            "full",
            "api = \"^0.1\"\nside = \"both\"",
            "[permissions]\nfilesystem = \"mod_data\"\nnetwork = false\n\
             [budget]\ntick_ms = 0.25\nmemory_mb = 64\n\
             [wasm]\nserver = \"build/server.wasm\"\nclient = \"build/client.wasm\"\n\
             [[component]]\nname = \"pipes:flow\"\nreplicate = true\nschema = \"u16\"",
        )
        .expect("valid");
        let code = info.code;
        assert_eq!(code.side, Side::Both);
        assert_eq!(code.server.as_deref(), Some("build/server.wasm"));
        assert!(code.permissions.mod_data && !code.permissions.network);
        assert_eq!(code.budget.tick, Duration::from_micros(250));
        assert_eq!(code.budget.memory_mb, 64);
        assert_eq!(code.components.len(), 1);
    }

    #[test]
    fn defaults_without_the_tables() {
        let code = read("defaults", "", "").expect("valid").code;
        assert_eq!(code.budget, ModBudget::default());
        assert_eq!(code.permissions, Permissions::default());
        assert!(code.server.is_none() && code.client.is_none());
    }

    #[test]
    fn the_current_and_previous_api_are_accepted() {
        for api in ["^0.2", "^0.1"] {
            read("api-ok", &format!("api = \"{api}\""), "").expect(api);
        }
    }

    #[test]
    fn invalid_manifests_say_why() {
        let api = "api = \"^0.1\"";
        for (case, extra, tables, expected) in [
            ("api", "api = \"^0.3\"", "", "not compatible"),
            (
                "noapi",
                "",
                "[wasm]\nserver = \"a.wasm\"",
                "needs [mod] api",
            ),
            (
                "side",
                "api = \"^0.1\"\nside = \"client\"",
                "[wasm]\nserver = \"a.wasm\"",
                "cannot have [wasm] server",
            ),
            (
                "side2",
                "api = \"^0.1\"\nside = \"server\"",
                "[wasm]\nclient = \"a.wasm\"",
                "cannot have [wasm] client",
            ),
            (
                "path",
                api,
                "[wasm]\nserver = \"../a.wasm\"",
                "relative .wasm",
            ),
            ("abs", api, "[wasm]\nserver = \"/a.wasm\"", "relative .wasm"),
            ("ext", api, "[wasm]\nserver = \"a.so\"", "relative .wasm"),
            ("fs", api, "[permissions]\nfilesystem = \"all\"", "mod_data"),
            (
                "net",
                "side = \"client\"",
                "[permissions]\nnetwork = true",
                "forbidden for client",
            ),
            (
                "typo",
                api,
                "[permissions]\nnetwrok = true",
                "unknown field",
            ),
            ("table", api, "[permision]\nnetwork = true", "unknown field"),
            ("tick", api, "[budget]\ntick_ms = 0.0", "tick_ms"),
            ("mem", api, "[budget]\nmemory_mb = 0", "memory_mb"),
            (
                "prefix",
                api,
                "[[component]]\nname = \"other:x\"",
                "pipes:<name>",
            ),
            (
                "twice",
                api,
                "[[component]]\nname = \"pipes:x\"\n[[component]]\nname = \"pipes:x\"",
                "twice",
            ),
            (
                "repl",
                "side = \"server\"",
                "[[component]]\nname = \"pipes:x\"\nreplicate = true\nschema = \"u8\"",
                "side = \"both\"",
            ),
            (
                "schema",
                api,
                "[[component]]\nname = \"pipes:x\"\nreplicate = true",
                "needs a schema",
            ),
        ] {
            let error = read(case, extra, tables).expect_err(case).to_string();
            assert!(error.contains(expected), "{case}: {error}");
        }
    }
}
