//! Changes one setting in the text of a `config.toml`, for `imetap config set` and
//! `imetap config unset`. The rest of the file keeps its comments and layout.

use anyhow::{Result, bail};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use super::Config;

/// The value given to `config set`: TOML, or else a string, so that a bare word such as `red` needs
/// no quotes.
pub fn parse_value(text: &str) -> Value {
    text.parse::<Value>().unwrap_or_else(|_| Value::from(text))
}

/// Sets (`Some`) or removes (`None`) the setting `key` (with a dot for a setting in a table, such
/// as `tap.retype`) in `text`, and returns the new text. Removing a setting that is not there
/// returns the text unchanged, and so does setting the value it has. The line endings of `text`
/// (CRLF or LF) are kept. Fails when the result is not a valid configuration, for example for an
/// unknown key or a bad value.
pub fn set_key(text: &str, key: &str, value: Option<Value>) -> Result<String> {
    let crlf = text.contains("\r\n");
    let mut document: DocumentMut = text.replace("\r\n", "\n").parse()?;
    let path: Vec<&str> = key.split('.').map(str::trim).collect();
    if path.iter().any(|part| part.is_empty()) {
        bail!("`{key}` is not a setting name");
    }
    set_path(document.as_table_mut(), &path, value)?;
    let text = document.to_string();
    Config::parse(&text)?;
    Ok(if crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    })
}

/// The value without its spaces and comments, to tell whether a value changes.
fn bare(value: &Value) -> String {
    let mut value = value.clone();
    value.decor_mut().clear();
    value.to_string()
}

/// Sets or removes the value at `path` below `table`. A value that changes keeps its comments, and
/// a table that a removal leaves empty goes too.
fn set_path(table: &mut dyn TableLike, path: &[&str], value: Option<Value>) -> Result<()> {
    let [key, rest @ ..] = path else {
        bail!("an empty setting name");
    };
    if !rest.is_empty() {
        let removes = value.is_none();
        if removes && table.get(key).is_none() {
            return Ok(());
        }
        let item = table.entry(key).or_insert(Item::Table(Table::new()));
        let Some(inner) = item.as_table_like_mut() else {
            bail!("`{key}` is a value, not a table of settings");
        };
        set_path(inner, rest, value)?;
        let empty = inner.is_empty();
        if removes && empty {
            remove_keeping_comments(table, key);
        }
        return Ok(());
    }
    let Some(value) = value else {
        remove_keeping_comments(table, key);
        return Ok(());
    };
    match table.get_mut(key) {
        Some(Item::Value(old)) if bare(old) == bare(&value) => {}
        Some(Item::Value(old)) => {
            let decor = old.decor().clone();
            *old = value;
            *old.decor_mut() = decor;
        }
        _ => {
            table.insert(key, Item::Value(value));
        }
    }
    Ok(())
}

/// Removes a key. The comments right above a key belong to it in `toml_edit`. The paragraphs of
/// comments that a blank line separates from the key (for example the header of a section) are not
/// about the key, so they move to the next item.
fn remove_keeping_comments(table: &mut dyn TableLike, key: &str) {
    let prefix = table
        .key(key)
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .to_owned();
    let next = table
        .iter()
        .map(|(k, _)| k.to_owned())
        .skip_while(|k| k != key)
        .nth(1);
    table.remove(key);
    let Some(end) = prefix.rfind("\n\n") else {
        return;
    };
    let kept = &prefix[..end + 2];
    let Some(next) = next else {
        return;
    };
    // A section has its comments on the table, a value on its key.
    if let Some(Item::Table(section)) = table.get_mut(&next) {
        let decor = section.decor_mut();
        let old = decor.prefix().and_then(|p| p.as_str()).unwrap_or("");
        decor.set_prefix(format!("{kept}{old}"));
    } else if let Some(mut k) = table.key_mut(&next) {
        let old = k
            .leaf_decor()
            .prefix()
            .and_then(|p| p.as_str())
            .unwrap_or("");
        let joined = format!("{kept}{old}");
        k.leaf_decor_mut().set_prefix(joined);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_TOML;

    const TEXT: &str = "# imetap\n\n[tap]\n# The gap.\ngap_ms = 500 # ms\n\n# Retype.\nretype = false\n\n[hud]\nenabled = true\n";

    fn set(text: &str, key: &str, value: &str) -> Result<String> {
        set_key(text, key, Some(parse_value(value)))
    }

    #[test]
    fn a_set_keeps_the_comments_and_a_bare_word_is_a_string() {
        let text = set(TEXT, "tap.gap_ms", "400").unwrap();
        assert!(text.contains("# The gap.\ngap_ms = 400 # ms\n"), "{text}");
        assert!(text.starts_with("# imetap\n\n[tap]\n"), "{text}");
        let text = set(&text, "hud.lang_colors.chinese", "green").unwrap();
        assert!(
            text.contains("[hud.lang_colors]\nchinese = \"green\"\n"),
            "{text}"
        );
        assert_eq!(Config::parse(&text).unwrap().tap.gap_ms, 400);
    }

    #[test]
    fn crlf_is_kept_and_setting_the_same_value_changes_nothing() {
        let crlf = TEXT.replace('\n', "\r\n");
        assert_eq!(set(&crlf, "tap.gap_ms", "500").unwrap(), crlf);
        let text = set(&crlf, "tap.gap_ms", "400").unwrap();
        assert_eq!(text, crlf.replace("500", "400"));
        let example = DEFAULT_TOML;
        let text = set(example, "tap.retype", "true").unwrap();
        assert_eq!(text, example.replacen("retype = false", "retype = true", 1));
    }

    #[test]
    fn an_unset_removes_the_key_and_a_table_it_empties() {
        let text = set_key(TEXT, "tap.retype", None).unwrap();
        assert!(!text.contains("retype"), "{text}");
        assert!(text.contains("# The gap.\ngap_ms = 500"), "{text}");
        let text = set_key(&text, "tap.gap_ms", None).unwrap();
        assert!(!text.contains("[tap]"), "{text}");
        assert!(text.contains("[hud]\nenabled = true"), "{text}");
        assert_eq!(set_key(&text, "tray.lang_indicator", None).unwrap(), text);
    }

    #[test]
    fn an_unknown_key_or_a_bad_value_is_refused() {
        assert!(set(TEXT, "tap.nope", "1").is_err());
        assert!(set(TEXT, "tap.gap_ms", "soon").is_err());
        assert!(set(TEXT, "tap.gap_ms.x", "1").is_err());
        assert!(set(TEXT, "tap..gap_ms", "1").is_err());
    }
}
