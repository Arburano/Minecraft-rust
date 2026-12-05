//! Menu string tables (T1-40): `data/lang/<code>.toml` in the build's mods
//! (`core` ships `en` and `uk`). A table is a flat TOML table of
//! `"key" = "text"`. Lookups fall back to English, then to the key itself,
//! so a missing string shows its key instead of failing.
//!
//! For now the last mod in load order that has a language's file provides
//! the whole table (`ModSet::find`); merging tables across mods can follow.

use std::collections::HashMap;

use world::ModSet;

/// The language every table falls back to.
pub const FALLBACK: &str = "en";

/// A language's strings with the English fallback.
#[derive(Clone, Debug, Default)]
pub struct Strings {
    lang: String,
    table: HashMap<String, String>,
    fallback: HashMap<String, String>,
}

/// Parses one table: a flat TOML table whose values are strings.
pub fn parse(text: &str) -> Result<HashMap<String, String>, String> {
    let value: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    value
        .into_iter()
        .map(|(k, v)| match v {
            toml::Value::String(s) => Ok((k, s)),
            other => Err(format!(
                "{k}: expected a string, found {}",
                other.type_str()
            )),
        })
        .collect()
}

fn load_table(mods: &ModSet, lang: &str) -> Result<HashMap<String, String>, String> {
    let Some(path) = mods.find(&format!("lang/{lang}.toml")) else {
        return Ok(HashMap::new());
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The language codes the build's mods have tables for (`lang/*.toml`),
/// sorted, English first.
#[must_use]
pub fn languages(mods: &ModSet) -> Vec<String> {
    let Some(en) = mods.find(&format!("lang/{FALLBACK}.toml")) else {
        return vec![FALLBACK.to_owned()];
    };
    let mut codes: Vec<String> = en
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_suffix(".toml").map(str::to_owned)
        })
        .filter(|c| c != FALLBACK)
        .collect();
    codes.sort();
    codes.insert(0, FALLBACK.to_owned());
    codes
}

impl Strings {
    /// Builds the strings from two parsed tables (`lang` and English).
    #[must_use]
    pub fn from_tables(
        lang: &str,
        table: HashMap<String, String>,
        fallback: HashMap<String, String>,
    ) -> Self {
        Self {
            lang: lang.to_owned(),
            table,
            fallback,
        }
    }

    /// Loads `lang` and the English fallback from the build's mods. A
    /// language without a file gives the English strings.
    pub fn load(mods: &ModSet, lang: &str) -> Result<Self, String> {
        let fallback = load_table(mods, FALLBACK)?;
        let table = if lang == FALLBACK {
            HashMap::new()
        } else {
            load_table(mods, lang)?
        };
        Ok(Self::from_tables(lang, table, fallback))
    }

    /// The language code these strings were loaded for.
    #[must_use]
    pub fn lang(&self) -> &str {
        &self.lang
    }

    /// The text for `key`: this language's, else English, else the key.
    #[must_use]
    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.table
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map_or(key, String::as_str)
    }

    /// The text for `key` with `{0}`, `{1}`, … replaced by `args` in order
    /// (word order differs between languages, so the table places them).
    #[must_use]
    pub fn fmt(&self, key: &str, args: &[&dyn std::fmt::Display]) -> String {
        let mut out = self.get(key).to_owned();
        for (i, a) in args.iter().enumerate() {
            out = out.replace(&format!("{{{i}}}"), &a.to_string());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> ModSet {
        world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build")
    }

    #[test]
    fn lookups_fall_back_to_english_then_the_key() {
        let en = parse("\"a\" = \"A\"\n\"b\" = \"B\"").expect("en");
        let uk = parse("\"a\" = \"А\"").expect("uk");
        let s = Strings::from_tables("uk", uk, en);
        assert_eq!(s.get("a"), "А");
        assert_eq!(s.get("b"), "B");
        assert_eq!(s.get("c"), "c");
    }

    #[test]
    fn arguments_go_where_the_table_puts_them() {
        let en = parse("\"a\" = \"{0} of {1}\"").expect("en");
        let uk = parse("\"a\" = \"{1}: {0}\"").expect("uk");
        let s = Strings::from_tables("uk", uk, en);
        assert_eq!(s.fmt("a", &[&3, &"x"]), "x: 3");
        assert_eq!(s.fmt("missing", &[&3]), "missing");
    }

    #[test]
    fn old_settings_files_get_english() {
        let s: crate::settings::Settings = toml::from_str("vsync = false").expect("settings");
        assert_eq!(s.language, FALLBACK);
    }

    #[test]
    fn non_string_values_are_errors() {
        assert!(parse("\"a\" = 1").is_err());
        assert!(parse("[section]\n\"a\" = \"x\"").is_err());
    }

    #[test]
    fn core_ships_english_and_ukrainian_with_the_same_keys() {
        let mods = core();
        let en = load_table(&mods, "en").expect("en");
        let uk = load_table(&mods, "uk").expect("uk");
        assert!(!en.is_empty());
        let mut a: Vec<_> = en.keys().collect();
        let mut b: Vec<_> = uk.keys().collect();
        a.sort();
        b.sort();
        assert_eq!(a, b, "en.toml and uk.toml must have the same keys");
        let s = Strings::load(&mods, "uk").expect("uk");
        assert_eq!(s.get("settings.language"), "Мова");
        assert_eq!(languages(&mods), ["en", "uk"]);
        let s = Strings::load(&mods, "xx").expect("unknown language");
        assert_eq!(s.get("settings.language"), "Language");
    }
}
