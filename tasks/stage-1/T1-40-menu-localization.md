# T1-40. Menu localization

- **Status:** needs-owner (cloud part done; laptop look check in Ukrainian)
- **Depends on:** —
- **Owner:** agent (cloud)

## Goal

String tables in the `core` mod data: an English and a Ukrainian table, plus a language choice in the settings. `docs/open-questions.md` has no question about languages (checked 2026-12-04), so nothing waits on the owner.

## Survey

- The menu (`crates/client/src/menu.rs`) has about 114 literal UI strings; `app.rs` has about 9 (hotbar messages, the debug overlay). The debug overlay (F3) stays English: it is for developers.
- `settings.toml` has no language field.
- `ModSet::find(file)` returns the last mod's `data/<file>` in load order.

## Plan

1. **(done)** `client::i18n`:
   - `Strings::load(mods, lang)`;
   - `get(key)` falls back to English, then to the key;
   - tables `mods/core/data/lang/{en,uk}.toml` (flat `"key" = "text"`);
   - tests: the fallback order, non-string values rejected, `en` and `uk` have the same keys.
2. **(done)** `Settings::language` (default `"en"`, serde default, so old files load), and a "Language" choice in the settings menu. The list of languages = the `lang/*.toml` files present in the build's mods.
3. **(done)** Replace the menu's literals with `strings.get("…")` keys. Fill `en.toml` and `uk.toml` with every key. The same-keys test keeps them in step.
4. **(done)** Docs: `client-menu-and-updater.md` (settings, strings), `docs/modding/` (how a mod adds a language).
5. Later (not this task): merging tables across mods instead of last-mod-wins.

## Result

- About 110 menu literals in `menu.rs` replaced by keys; 105 keys in `mods/core/data/lang/{en,uk}.toml`. `Strings::fmt` fills `{0}`, `{1}`, … so a table can reorder arguments.
- `Menu` holds the strings (`set_strings`, `strings`); the app loads them at start and again when a saved `language` differs. The pause screen and the HUD's loading notice take their texts from them; so do the "Loading terrain…" and "Flying" notices in `app.rs`.
- Kept English: the legal notice (`docs/legal.md` rule 4), the working title, the F3 overlay, errors from lower crates.
- The look check in Ukrainian (longer texts in the 180 px tab column and the 300 px pause buttons) is for the laptop: `MENU_PREVIEW_LANG=uk MENU_PREVIEW_DIR=… cargo test -p client --bin client menu_preview -- --ignored`.
- Report: `task-reports/t1-40-menu-localization.md`.
