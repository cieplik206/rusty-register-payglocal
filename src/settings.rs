//! The method's settings form in the admin panel (Configuration → Sales → Payment Methods →
//! PayGlocal) and the values stored through it.
//!
//! The provider adds the section to `config('core')` when it boots, replacing an entry of the
//! same key (one the core still ships) and leaving every other entry as it is, so the form is
//! there whether or not the core keeps its own copy. The codes are the original package's
//! (`sales.payment_methods.payglocal.*`), with its activation conditions, validation and channel
//! and locale scopes, so the rows stores already hold keep working.
//!
//! What the environment sets takes precedence over the form; such a field says so in its help
//! text. The merchant's private key is never part of the form: the panel prints stored values
//! back into the page, so the key is read only from the environment or a file it names.

use std::collections::HashMap;

use rusty_register::models::core::CoreConfig;
use rusty_register::support::core::config;
use rusty_register::support::translator;
use serde_json::{Value, json};

use crate::config::PayGlocalConfig;
use crate::lang;

/// The section's key in `config('core')`, and the prefix of its codes.
pub const KEY: &str = "sales.payment_methods.payglocal";

/// The original package's field codes the plugin reads, with the variable that overrides each.
pub const FIELDS: [(&str, &[&str]); 11] = [
    ("active", &["PAYGLOCAL_ENABLED"]),
    ("title", &["PAYGLOCAL_TITLE"]),
    ("description", &["PAYGLOCAL_DESCRIPTION"]),
    ("image", &["PAYGLOCAL_IMAGE_URL"]),
    ("merchant_id", &["PAYGLOCAL_MERCHANT_ID"]),
    ("public_key_id", &["PAYGLOCAL_PUBLIC_KEY_ID"]),
    ("private_key_id", &["PAYGLOCAL_PRIVATE_KEY_ID"]),
    (
        "payglocal_public_key",
        &["PAYGLOCAL_PUBLIC_KEY", "PAYGLOCAL_PUBLIC_KEY_FILE"],
    ),
    ("accepted_currencies", &["PAYGLOCAL_ACCEPTED_CURRENCIES"]),
    ("sandbox", &["PAYGLOCAL_SANDBOX", "PAYGLOCAL_API_URL"]),
    ("sort", &["PAYGLOCAL_SORT"]),
];

/// The title and description the original package's configuration defaults to, which the
/// order grids and reports show for a store that never saved its own.
const ORIGINAL_DEFAULT_TITLE: &str = "PayGlocal";

/// The original package's code for the merchant's private key, which the plugin neither shows
/// nor reads.
pub const LEGACY_PRIVATE_KEY: &str = "merchant_private_key";

/// Adds the section to `config('core')`: in place of an entry with the same key, else at the
/// end, without touching the others. Running it again changes nothing.
pub fn merge_into_core(environment: &PayGlocalConfig) {
    let section = section(environment);
    let mut items = match config::get("core") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };

    let mut placed = false;
    items.retain_mut(|item| {
        if item["key"].as_str() != Some(KEY) {
            return true;
        }
        if placed {
            return false;
        }
        *item = section.clone();
        placed = true;
        true
    });
    if !placed {
        items.push(section);
    }

    if config::get("core") != Some(&Value::Array(items.clone())) {
        config::set("core", Value::Array(items));
    }
}

/// The section as the original package declared it, without the private key, with the labels
/// the core's translations hold (else the plugin's, in the store's default locale) and a note on
/// each field the environment overrides.
pub fn section(environment: &PayGlocalConfig) -> Value {
    let label = |key: &str| label(key);
    let mut fields = vec![
        json!({
            "name": "active",
            "title": label("status"),
            "type": "boolean",
            "default": false,
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "title",
            "title": label("title"),
            "type": "text",
            "default": ORIGINAL_DEFAULT_TITLE,
            "depends": "active:1",
            "validation": "required_if:active,1",
            "channel_based": true,
            "locale_based": true,
        }),
        json!({
            "name": "description",
            "title": label("description"),
            "type": "textarea",
            "default": ORIGINAL_DEFAULT_TITLE,
            "depends": "active:1",
            "channel_based": true,
            "locale_based": true,
        }),
        json!({
            "name": "image",
            "title": label("logo"),
            "info": label("logo-information"),
            "type": "image",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
            "validation": "mimes:bmp,jpeg,jpg,png,webp",
        }),
        json!({
            "name": "merchant_id",
            "title": label("merchant-id"),
            "info": label("payglocal-merchant-id-info"),
            "type": "password",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "public_key_id",
            "title": label("public-key-id"),
            "info": label("payglocal-public-key-id-info"),
            "type": "password",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "private_key_id",
            "title": label("private-key-id"),
            "info": format!(
                "{} {}",
                plugin_label("payglocal-private-key-id-info"),
                plugin_label("merchant-private-key-info")
            ),
            "type": "password",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "payglocal_public_key",
            "title": label("payglocal-public-key"),
            "info": label("payglocal-public-key-info"),
            "type": "textarea",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "accepted_currencies",
            "title": label("accepted-currencies"),
            "info": label("accepted-currencies-info"),
            "type": "text",
            "default": crate::config::DEFAULT_ACCEPTED_CURRENCIES,
            "depends": "active:1",
            "validation": "required_if:sales.payment_methods.payglocal.active,1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "sandbox",
            "title": label("sandbox"),
            "info": label("payglocal-sandbox-info"),
            "type": "boolean",
            "default": true,
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        }),
        json!({
            "name": "sort",
            "title": label("sort-order"),
            "type": "number",
            "default": crate::config::DEFAULT_SORT,
            "depends": "active:1",
            "validation": "required_if:active,1|integer|min:1",
            "channel_based": true,
            "locale_based": false,
        }),
    ];

    for field in &mut fields {
        let name = field["name"].as_str().unwrap_or_default().to_owned();
        if let Some(variable) = overridden_by(environment, &name) {
            field["info"] = json!(lang::get_in(
                &translator::default_locale(),
                "admin.env-override",
                &[("name", variable)]
            ));
        }
    }

    json!({
        "key": KEY,
        "name": label("payglocal"),
        "info": label("payglocal-info"),
        "sort": 7,
        "fields": fields,
    })
}

/// The variable that sets the field in the environment, if one does.
pub fn overridden_by(environment: &PayGlocalConfig, field: &str) -> Option<&'static str> {
    let set = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.trim().is_empty());

    match field {
        "active" => environment.enabled.map(|_| "PAYGLOCAL_ENABLED"),
        "title" => set(&environment.title).then_some("PAYGLOCAL_TITLE"),
        "description" => set(&environment.description).then_some("PAYGLOCAL_DESCRIPTION"),
        "image" => set(&environment.image_url).then_some("PAYGLOCAL_IMAGE_URL"),
        "merchant_id" => set(&environment.merchant_id).then_some("PAYGLOCAL_MERCHANT_ID"),
        "public_key_id" => set(&environment.public_key_id).then_some("PAYGLOCAL_PUBLIC_KEY_ID"),
        "private_key_id" => set(&environment.private_key_id).then_some("PAYGLOCAL_PRIVATE_KEY_ID"),
        "payglocal_public_key" => {
            if set(&environment.public_key) {
                Some("PAYGLOCAL_PUBLIC_KEY")
            } else {
                set(&environment.public_key_file).then_some("PAYGLOCAL_PUBLIC_KEY_FILE")
            }
        }
        "accepted_currencies" => set(&environment.accepted_currencies).then_some("PAYGLOCAL_ACCEPTED_CURRENCIES"),
        "sandbox" => {
            if environment.sandbox.is_some() {
                Some("PAYGLOCAL_SANDBOX")
            } else {
                set(&environment.api_url).then_some("PAYGLOCAL_API_URL")
            }
        }
        "sort" => environment.sort.map(|_| "PAYGLOCAL_SORT"),
        _ => None,
    }
}

/// The core's translation key for the label when the core holds it, so the panel shows it in
/// the admin's locale; else the plugin's own text in the store's default locale.
fn label(key: &str) -> String {
    let core_key = format!("admin::app.configuration.index.sales.payment-methods.{key}");

    if translator::has_in(&core_key, &translator::fallback_locale()) {
        core_key
    } else {
        plugin_label(key)
    }
}

fn plugin_label(key: &str) -> String {
    let plugin_key = format!("admin.{key}");
    let text = lang::get_in(&translator::default_locale(), &plugin_key, &[]);

    if text == plugin_key {
        // A label every payment method shares and the core no longer holds.
        key.replace('-', " ")
    } else {
        text
    }
}

/// The values saved through the form for the channel and locale: for each code, the row of the
/// channel (and the locale, for a localised field), else a row saved without them.
pub async fn stored(channel: Option<&str>, locale: &str) -> laravel::Result<HashMap<String, String>> {
    let rows = CoreConfig::query()
        .filter(CoreConfig::code.starts_with(format!("{KEY}.")))
        .get()
        .await?;

    Ok(pick(&rows, channel, locale))
}

/// [`stored`] over rows already read.
pub fn pick(rows: &[CoreConfig], channel: Option<&str>, locale: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();

    for (name, _) in FIELDS {
        let code = format!("{KEY}.{name}");
        let locale_based = matches!(name, "title" | "description");
        let scope = |row: &&CoreConfig| {
            let channel_rank = match (row.channel_code.as_deref(), channel) {
                (Some(saved), Some(channel)) if saved == channel => Some(0),
                (None, _) => Some(1),
                _ => None,
            }?;
            let locale_rank = if !locale_based {
                0
            } else {
                match row.locale_code.as_deref() {
                    Some(saved) if saved == locale => 0,
                    None => 1,
                    Some(_) => return None,
                }
            };
            Some(channel_rank + locale_rank)
        };

        if let Some(row) = rows
            .iter()
            .filter(|row| row.code == code)
            .filter_map(|row| scope(&row).map(|rank| (rank, row)))
            .min_by_key(|(rank, row)| (*rank, std::cmp::Reverse(row.id)))
            .map(|(_, row)| row)
        {
            values.insert(name.to_owned(), row.value.clone());
        }
    }

    values
}

/// Whether the store still holds a private key saved through the original package's form.
pub async fn holds_legacy_private_key() -> laravel::Result<bool> {
    Ok(CoreConfig::query()
        .filter(CoreConfig::code.eq(format!("{KEY}.{LEGACY_PRIVATE_KEY}")))
        .get()
        .await?
        .iter()
        .any(|row| !row.value.trim().is_empty()))
}
