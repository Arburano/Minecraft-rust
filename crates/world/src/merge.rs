//! Merged data lists (T1-27, open question 23): mods that declare
//! `extends = ["<slot>"]` add entries to lists of the slot provider's data
//! file, instead of one mod owning the whole file (ADR-0017 amendment).
//!
//! The provider opts in per list with a `[merge]` table in its file:
//!
//! ```toml
//! [merge]
//! biomes = { before = "plains" }   # new biomes go before the catch-all
//! tree_kinds = {}                  # appended at the end
//! ```
//!
//! Each list is an array of tables keyed by a field (`key`, default `id`).
//! An extending mod's file under the same path holds only such lists. Its
//! entries join in load order. An entry whose key another mod already uses is
//! refused, naming both mods. Everything else in the file stays the
//! provider's. Without extending mods the provider's text is used as is,
//! minus the `[merge]` table.

use toml::{Table, Value};

/// How one list merges.
struct ListRule {
    /// The field that identifies an entry.
    key: String,
    /// New entries go before the provider's entry with this key; at the end
    /// if `None`.
    before: Option<String>,
}

/// Reads the provider's `[merge]` table (and removes it from `table`).
fn take_rules(table: &mut Table, provider: &str) -> Result<Vec<(String, ListRule)>, String> {
    let Some(merge) = table.remove("merge") else {
        return Ok(Vec::new());
    };
    let Value::Table(merge) = merge else {
        return Err(format!("{provider}: [merge] must be a table of lists"));
    };
    let mut rules = Vec::new();
    for (list, rule) in merge {
        let Value::Table(rule) = rule else {
            return Err(format!(
                "{provider}: [merge] {list} must be a table, e.g. {list} = {{}}"
            ));
        };
        let mut key = "id".to_owned();
        let mut before = None;
        for (k, v) in rule {
            match (k.as_str(), v) {
                ("key", Value::String(s)) => key = s,
                ("before", Value::String(s)) => before = Some(s),
                (other, _) => {
                    return Err(format!(
                        "{provider}: [merge] {list}: unknown or mistyped field {other:?} \
                         (known: key = \"<field>\", before = \"<key>\")"
                    ));
                }
            }
        }
        rules.push((list, ListRule { key, before }));
    }
    Ok(rules)
}

/// The key of an entry of list `list`.
fn key_of<'a>(entry: &'a Value, rule: &ListRule, list: &str, who: &str) -> Result<&'a str, String> {
    entry
        .as_table()
        .and_then(|t| t.get(&rule.key))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "{who}: every entry of {list} needs a string field {:?} (its key)",
                rule.key
            )
        })
}

/// Merges the extending mods' lists into the provider's file. `provider` and
/// each extension are `(mod id, file text)`; extensions in load order.
/// Returns the text the slot's readers parse.
pub fn merge_lists(provider: (&str, &str), extensions: &[(&str, &str)]) -> Result<String, String> {
    let (pid, ptext) = provider;
    if extensions.is_empty() && !ptext.contains("[merge") && !ptext.contains("merge.") {
        return Ok(ptext.to_owned());
    }
    let mut table: Table = toml::from_str(ptext).map_err(|e| format!("{pid}: {e}"))?;
    let rules = take_rules(&mut table, pid)?;
    if extensions.is_empty() {
        return toml::to_string(&table).map_err(|e| format!("{pid}: {e}"));
    }
    if rules.is_empty() {
        let ids: Vec<&str> = extensions.iter().map(|e| e.0).collect();
        return Err(format!(
            "{} extend(s) {pid}'s file, but {pid} declares no [merge] lists",
            ids.join(", ")
        ));
    }
    for (list, rule) in &rules {
        // Who owns each key so far (for the duplicate message).
        let mut owners: Vec<(String, String)> = Vec::new();
        let mut entries: Vec<Value> = match table.remove(list) {
            None => Vec::new(),
            Some(Value::Array(a)) => a,
            Some(_) => return Err(format!("{pid}: {list} must be a list of tables")),
        };
        for e in &entries {
            owners.push((key_of(e, rule, list, pid)?.to_owned(), pid.to_owned()));
        }
        let mut added: Vec<Value> = Vec::new();
        for (eid, etext) in extensions {
            let ext: Table = toml::from_str(etext).map_err(|e| format!("{eid}: {e}"))?;
            let Some(v) = ext.get(list) else { continue };
            let Value::Array(items) = v else {
                return Err(format!("{eid}: {list} must be a list of tables"));
            };
            for item in items {
                let k = key_of(item, rule, list, eid)?;
                if let Some((_, owner)) = owners.iter().find(|(o, _)| o == k) {
                    return Err(format!(
                        "{list} entry {k:?} is defined by both {owner} and {eid}"
                    ));
                }
                owners.push((k.to_owned(), (*eid).to_owned()));
                added.push(item.clone());
            }
        }
        let at = match &rule.before {
            None => entries.len(),
            Some(b) => entries
                .iter()
                .position(|e| e.get(&rule.key).and_then(Value::as_str) == Some(b.as_str()))
                .ok_or_else(|| {
                    format!("{pid}: [merge] {list} before = {b:?}, but {list} has no such entry")
                })?,
        };
        entries.splice(at..at, added);
        table.insert(list.clone(), Value::Array(entries));
    }
    // An extension may only touch the declared lists.
    for (eid, etext) in extensions {
        let ext: Table = toml::from_str(etext).map_err(|e| format!("{eid}: {e}"))?;
        if let Some(k) = ext.keys().find(|k| !rules.iter().any(|(l, _)| l == *k)) {
            let lists: Vec<&str> = rules.iter().map(|(l, _)| l.as_str()).collect();
            return Err(format!(
                "{eid}: {k:?} is not a list {pid} lets other mods extend (mergeable: {})",
                lists.join(", ")
            ));
        }
    }
    toml::to_string(&table).map_err(|e| format!("{pid}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROVIDER: &str = r#"
sea_level = 62
[merge]
biomes = { before = "plains" }
tree_kinds = {}

[[biomes]]
id = "desert"
top = "sand"

[[biomes]]
id = "plains"
top = "grass"

[[tree_kinds]]
id = "birch"
"#;

    fn ids(text: &str, list: &str) -> Vec<String> {
        let t: Table = toml::from_str(text).expect("toml");
        t[list]
            .as_array()
            .expect("list")
            .iter()
            .map(|e| e["id"].as_str().expect("id").to_owned())
            .collect()
    }

    #[test]
    fn extensions_join_before_the_catch_all_in_load_order() {
        let a = "[[biomes]]\nid = \"swamp\"\ntop = \"mud\"\n";
        let b = "[[biomes]]\nid = \"tundra\"\ntop = \"snow\"\n[[tree_kinds]]\nid = \"palm\"\n";
        let out = merge_lists(("base", PROVIDER), &[("a", a), ("b", b)]).expect("merged");
        assert_eq!(ids(&out, "biomes"), ["desert", "swamp", "tundra", "plains"]);
        assert_eq!(ids(&out, "tree_kinds"), ["birch", "palm"]);
        let t: Table = toml::from_str(&out).expect("toml");
        assert!(
            !t.contains_key("merge"),
            "the rules are not part of the data"
        );
        assert_eq!(t["sea_level"].as_integer(), Some(62));
    }

    #[test]
    fn without_extensions_only_the_rules_go() {
        let out = merge_lists(("base", PROVIDER), &[]).expect("merged");
        assert_eq!(ids(&out, "biomes"), ["desert", "plains"]);
        assert!(
            !toml::from_str::<Table>(&out)
                .expect("toml")
                .contains_key("merge")
        );
        // A file without [merge] and without extensions is passed through
        // unchanged, byte for byte.
        let plain = "a = 1 # comment\n";
        assert_eq!(merge_lists(("base", plain), &[]).expect("same"), plain);
    }

    #[test]
    fn conflicts_and_foreign_keys_are_refused_with_both_names() {
        let dup = "[[biomes]]\nid = \"desert\"\n";
        let e = merge_lists(("base", PROVIDER), &[("a", dup)]).expect_err("duplicate");
        assert!(
            e.contains("\"desert\"") && e.contains("base") && e.contains(" a"),
            "{e}"
        );
        let twice = "[[biomes]]\nid = \"swamp\"\n";
        let e = merge_lists(("base", PROVIDER), &[("a", twice), ("b", twice)]).expect_err("dup");
        assert!(e.contains("both a and b"), "{e}");
        let other = "sea_level = 10\n";
        let e = merge_lists(("base", PROVIDER), &[("a", other)]).expect_err("not a list");
        assert!(e.contains("sea_level") && e.contains("biomes"), "{e}");
        let no_key = "[[biomes]]\ntop = \"x\"\n";
        assert!(merge_lists(("base", PROVIDER), &[("a", no_key)]).is_err());
        let e = merge_lists(("base", "x = 1\n"), &[("a", "[[biomes]]\nid = \"s\"\n")])
            .expect_err("no rules");
        assert!(e.contains("declares no [merge]"), "{e}");
        let bad_before = "[merge]\nbiomes = { before = \"nope\" }\n[[biomes]]\nid = \"a\"\n";
        assert!(merge_lists(("base", bad_before), &[("a", "[[biomes]]\nid = \"b\"\n")]).is_err());
    }
}
