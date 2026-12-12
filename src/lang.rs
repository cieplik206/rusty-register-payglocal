//! The plugin's strings (the original package's `payglocal::app` translations, in every locale it
//! shipped, and the plugin's own), in the storefront's current locale with English as fallback.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::Value;

/// Every locale's file, embedded so the strings travel with the binary.
const FILES: &[(&str, &str)] = &[
    ("ar", include_str!("../resources/lang/ar.json")),
    ("bn", include_str!("../resources/lang/bn.json")),
    ("ca", include_str!("../resources/lang/ca.json")),
    ("de", include_str!("../resources/lang/de.json")),
    ("en", include_str!("../resources/lang/en.json")),
    ("es", include_str!("../resources/lang/es.json")),
    ("fa", include_str!("../resources/lang/fa.json")),
    ("fr", include_str!("../resources/lang/fr.json")),
    ("he", include_str!("../resources/lang/he.json")),
    ("hi_IN", include_str!("../resources/lang/hi_IN.json")),
    ("id", include_str!("../resources/lang/id.json")),
    ("it", include_str!("../resources/lang/it.json")),
    ("ja", include_str!("../resources/lang/ja.json")),
    ("nl", include_str!("../resources/lang/nl.json")),
    ("pl", include_str!("../resources/lang/pl.json")),
    ("pt_BR", include_str!("../resources/lang/pt_BR.json")),
    ("ro", include_str!("../resources/lang/ro.json")),
    ("ru", include_str!("../resources/lang/ru.json")),
    ("sin", include_str!("../resources/lang/sin.json")),
    ("sw", include_str!("../resources/lang/sw.json")),
    ("tr", include_str!("../resources/lang/tr.json")),
    ("uk", include_str!("../resources/lang/uk.json")),
    ("zh_CN", include_str!("../resources/lang/zh_CN.json")),
];

static CATALOGS: LazyLock<HashMap<&'static str, HashMap<String, String>>> = LazyLock::new(|| {
    FILES
        .iter()
        .map(|(locale, json)| {
            (
                *locale,
                flatten(&serde_json::from_str(json).expect("the plugin's translations parse")),
            )
        })
        .collect()
});

/// The locales the plugin has strings for.
pub fn locales() -> Vec<&'static str> {
    FILES.iter().map(|(locale, _)| *locale).collect()
}

/// The storefront's locale, when the plugin speaks it, else English.
pub fn locale() -> String {
    let locale = rusty_register::support::translator::locale();

    if CATALOGS.contains_key(locale.as_str()) {
        locale
    } else {
        "en".to_owned()
    }
}

/// The string under `key` (`app.title`), or the key itself when no locale has it.
pub fn get(key: &str) -> String {
    get_with(key, &[])
}

/// The string under `key` with its `:placeholders` replaced.
pub fn get_with(key: &str, replace: &[(&str, &str)]) -> String {
    get_in(&locale(), key, replace)
}

/// The string under `key` in `locale`, falling back to English.
pub fn get_in(locale: &str, key: &str, replace: &[(&str, &str)]) -> String {
    let line = CATALOGS
        .get(locale)
        .and_then(|catalog| catalog.get(key))
        .or_else(|| CATALOGS["en"].get(key))
        .cloned()
        .unwrap_or_else(|| key.to_owned());

    rusty_register::support::translator::make_replacements(&line, replace)
}

/// Every string of the current locale under `app.`, English filling the gaps, for the views.
pub fn all() -> Value {
    let mut strings = CATALOGS["en"].clone();

    if let Some(catalog) = CATALOGS.get(locale().as_str()) {
        strings.extend(catalog.clone());
    }

    serde_json::to_value(strings).unwrap_or_default()
}

/// The keys a locale has, for the tests.
pub fn keys(locale: &str) -> Vec<String> {
    let mut keys: Vec<String> = CATALOGS
        .get(locale)
        .map(|catalog| catalog.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

fn flatten(value: &Value) -> HashMap<String, String> {
    let mut strings = HashMap::new();
    walk(value, "", &mut strings);
    strings
}

fn walk(value: &Value, prefix: &str, strings: &mut HashMap<String, String>) {
    match value {
        Value::Object(entries) => {
            for (key, value) in entries {
                let key = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                walk(value, &key, strings);
            }
        }
        Value::String(line) => {
            strings.insert(prefix.to_owned(), line.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_locale_parses_and_keeps_the_original_strings() {
        let original = [
            "app.title",
            "app.description",
            "app.response.payment-failed",
            "app.response.payment-success",
            "app.response.provide-credentials",
            "app.response.supported-currency-error",
        ];

        assert_eq!(locales().len(), 23);
        for locale in locales() {
            let keys = keys(locale);
            for key in original {
                assert!(keys.iter().any(|known| known == key), "{locale} lacks {key}");
            }
        }
    }

    #[test]
    fn english_and_polish_have_the_same_strings() {
        assert_eq!(keys("en"), keys("pl"));
    }

    #[test]
    fn a_missing_locale_falls_back_to_english() {
        assert_eq!(get_in("xx", "app.title", &[]), "PayGlocal");
        assert_eq!(get_in("pl", "app.pay.retry", &[]), "Zapłać ponownie");
    }
}
