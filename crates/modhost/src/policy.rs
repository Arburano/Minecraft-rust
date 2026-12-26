//! Which imports a component may have (T3-02, ADR-0018 rule 5).
//!
//! The linker only ever holds the engine's own interfaces; this check runs
//! before linking so that a refused import is reported with the permission or
//! capability that would grant it, instead of wasmtime's "missing import".

use world::Capabilities;
use world::Capability;
use world::manifest::Permissions;

/// What one mod was granted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Grant {
    /// `[permissions]` of the mod.
    pub permissions: Permissions,
    /// `[requires] capabilities` of the mod.
    pub required: Capabilities,
    /// The build's capability set (the union over its mods).
    pub build: Capabilities,
}

/// The core interfaces of `engine:api`, open to every mod.
const CORE: [&str; 4] = ["types", "world-access", "components", "host-log"];

/// Interfaces that belong to an engine capability.
const CAPABILITY_INTERFACES: [(&str, Capability); 1] = [("grids", Capability::MovingGrids)];

/// Why `import` (`namespace:package/interface@version`) is refused, or `None`.
fn refusal(import: &str, grant: &Grant) -> Option<String> {
    let name = import.split('@').next().unwrap_or(import);
    if let Some(interface) = name.strip_prefix("engine:api/") {
        if CORE.contains(&interface) {
            return None;
        }
        let Some((_, capability)) = CAPABILITY_INTERFACES.iter().find(|(i, _)| *i == interface)
        else {
            return Some(format!("{import}: not an interface of this engine"));
        };
        return Some(if !grant.required.contains(*capability) {
            format!(
                "{import} needs capability {capability}: add it to [requires] capabilities in mod.toml"
            )
        } else if !grant.build.contains(*capability) {
            format!("{import}: the build does not have capability {capability}")
        } else {
            format!("{import}: this host does not provide the interface yet")
        });
    }
    let (permission, granted) = if name.starts_with("wasi:filesystem/") {
        ("filesystem = \"mod_data\"", grant.permissions.mod_data)
    } else if name.starts_with("wasi:sockets/") || name.starts_with("wasi:http/") {
        ("network = true", grant.permissions.network)
    } else {
        return Some(format!(
            "{import}: not part of engine:api, and no permission grants it"
        ));
    };
    Some(if granted {
        format!("{import}: permission granted, but this host does not provide the interface yet")
    } else {
        format!("{import} needs [permissions] {permission} in mod.toml")
    })
}

/// Every refused import with its reason.
pub(crate) fn refused<'a>(imports: impl Iterator<Item = &'a str>, grant: &Grant) -> Vec<String> {
    imports.filter_map(|i| refusal(i, grant)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_interfaces_need_the_requirement_and_the_build() {
        let zones = Capabilities::NONE.with(Capability::MovingGrids);
        let mut grant = Grant::default();
        let import = "engine:api/grids@0.1.1";
        let reason = |g: &Grant| refusal(import, g).expect("refused");
        assert!(reason(&grant).contains("add it to [requires]"));
        grant.required = zones;
        assert!(reason(&grant).contains("the build does not have"));
        grant.build = zones;
        assert!(reason(&grant).contains("does not provide the interface yet"));
    }

    #[test]
    fn core_interfaces_need_nothing() {
        for name in CORE {
            let import = format!("engine:api/{name}@0.1.0");
            assert_eq!(refusal(&import, &Grant::default()), None);
        }
        assert!(refusal("env", &Grant::default()).is_some());
    }
}
