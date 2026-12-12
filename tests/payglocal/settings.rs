//! The method's settings form in the admin panel: the section the plugin adds to the core's
//! configuration, saving it per channel and locale through the panel's own endpoint, reading it
//! back, the environment's precedence, and the private key kept out of the panel.

use laravel::Application;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::http::auth;
use rusty_register::models::core::CoreConfig;
use rusty_register::models::user::Admin;
use rusty_register::support::core::config;
use rusty_register_payglocal::config::CredentialsError;
use rusty_register_payglocal::settings::{self, KEY};
use rusty_register_payglocal::{CODE, PayGlocalConfig};
use serde_json::{Value, json};

use crate::keys;
use crate::other_method::{self, OtherMethodServiceProvider};
use crate::support::{Shopper, product, storefront};

const FORM: &str = "/admin/configuration/sales/payment_methods";

/// Only the merchant's private key in the environment: everything else comes from the panel.
fn private_key_only() -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(rusty_register_payglocal::PayGlocalServiceProvider);
        })
        .with_envs([(
            "PAYGLOCAL_MERCHANT_PRIVATE_KEY".to_owned(),
            keys::merchant().private.clone(),
        )])
        .create()
}

/// The full environment, switched off there.
fn switched_off_in_the_environment() -> Application {
    storefront(&[("PAYGLOCAL_ENABLED", "false")])
}

fn enabled_with_a_title() -> Application {
    storefront(&[("PAYGLOCAL_TITLE", "PayGlocal from the environment")])
}

async fn admin_session() -> laravel::Result<Value> {
    let admin = Admin::factory().create().await?;

    Ok(json!({ auth::admin::SESSION_KEY: admin.id }))
}

/// Saves the PayGlocal section through the panel's configuration endpoint.
async fn save(app: &Application, session: &Value, channel: &str, locale: &str, fields: Value) -> TestResponse {
    app.post(FORM)
        .with_session(session.clone())
        .header("accept", "application/json")
        .json(json!({
            "channel": channel,
            "locale": locale,
            "sales": { "payment_methods": { "payglocal": fields } },
        }))
        .await
}

fn panel_fields(title: &str) -> Value {
    json!({
        "active": "1",
        "title": title,
        "description": "Cards and wallets",
        "merchant_id": "panel_merchant",
        "public_key_id": "panel_public_kid",
        "private_key_id": "panel_private_kid",
        "payglocal_public_key": keys::pay_glocal().public,
        "accepted_currencies": "usd",
        "sandbox": "1",
        "sort": "3",
    })
}

async fn rows(name: &str) -> laravel::Result<Vec<CoreConfig>> {
    CoreConfig::query()
        .filter(CoreConfig::code.eq(format!("{KEY}.{name}")))
        .get()
        .await
}

/// What checkout lists under the plugin's code for the shopper's cart: the registry is the only
/// source of methods, so this is the plugin's own listing or nothing.
async fn listed(shopper: &Shopper<'_>) -> Vec<Value> {
    shopper
        .post_json(
            "/api/checkout/onepage/shipping-methods",
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .json()["payment_methods"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|method| method["method"] == CODE)
        .collect()
}

/// [`private_key_only`], beside another package that adds its own section.
fn private_key_only_beside_another_method() -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(rusty_register_payglocal::PayGlocalServiceProvider);
            providers.add(OtherMethodServiceProvider);
        })
        .with_envs([(
            "PAYGLOCAL_MERCHANT_PRIVATE_KEY".to_owned(),
            keys::merchant().private.clone(),
        )])
        .create()
}

#[laravel::test(app = private_key_only_beside_another_method)]
async fn the_section_is_added_once_beside_the_others(_app: Application) -> laravel::Result<()> {
    let items = config::get("core")
        .and_then(Value::as_array)
        .expect("config('core')")
        .clone();
    let keys: Vec<&str> = items.iter().filter_map(|item| item["key"].as_str()).collect();

    assert_eq!(
        keys.iter().filter(|key| **key == KEY).count(),
        1,
        "one PayGlocal section"
    );
    // The core's own parent group and another package's section are kept, each once.
    for other in ["sales.payment_methods", other_method::KEY] {
        assert_eq!(keys.iter().filter(|key| **key == other).count(), 1, "{other} is kept");
    }
    assert!(
        config::field(&format!("{}.title", other_method::KEY)).is_some(),
        "the other package's fields stay indexed"
    );

    // Booting it again changes nothing.
    settings::merge_into_core(&PayGlocalConfig::current());
    assert_eq!(
        config::get("core").and_then(Value::as_array).map(Vec::len),
        Some(items.len())
    );

    let section = items.iter().find(|item| item["key"] == KEY).unwrap();
    let names: Vec<&str> = section["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|field| field["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "active",
            "title",
            "description",
            "image",
            "merchant_id",
            "public_key_id",
            "private_key_id",
            "payglocal_public_key",
            "accepted_currencies",
            "sandbox",
            "sort"
        ],
        "the original codes, without the private key"
    );

    // The core indexes the fields with their scopes, as saving and reading them needs.
    let title = config::field(&format!("{KEY}.title")).expect("the title field is known to the core");
    assert_eq!(title["locale_based"], true);
    assert_eq!(title["channel_based"], true);
    assert_eq!(title["validation"], "required_if:active,1");
    let sort = config::field(&format!("{KEY}.sort")).expect("the sort field");
    assert_eq!(sort["validation"], "required_if:active,1|integer|min:1");
    assert_eq!(sort["locale_based"], false);
    assert_eq!(
        config::field(&format!("{KEY}.accepted_currencies")).unwrap()["validation"],
        "required_if:sales.payment_methods.payglocal.active,1"
    );
    assert!(config::field(&format!("{KEY}.{}", settings::LEGACY_PRIVATE_KEY)).is_none());

    // Labels: the core's translation keys while it holds them (so the panel shows them in the
    // admin's locale), else the plugin's own text.
    assert_eq!(
        title["title"],
        "admin::app.configuration.index.sales.payment-methods.title"
    );
    let own = "admin::app.configuration.index.sales.payment-methods.public-key-id";
    let expected = if rusty_register::support::translator::has_in(own, "en") {
        own
    } else {
        "Public Key ID"
    };
    assert_eq!(
        config::field(&format!("{KEY}.public_key_id")).unwrap()["title"],
        expected
    );
    println!("SETTINGS labels={}", if expected == own { "core" } else { "plugin" });

    Ok(())
}

#[laravel::test(app = private_key_only)]
async fn settings_saved_in_the_panel_are_read_back_per_channel_and_locale(app: Application) -> laravel::Result<()> {
    let product = product(&app, "40.00").await?;
    let session = admin_session().await?;

    save(&app, &session, "default", "en", panel_fields("Card via PayGlocal"))
        .await
        .assert_redirect();
    save(
        &app,
        &session,
        "default",
        "pl",
        json!({ "active": "1", "title": "Karta przez PayGlocal", "sort": "3", "accepted_currencies": "usd" }),
    )
    .await
    .assert_redirect();

    // Stored the way the core stores a channel's and a locale's values.
    let titles = rows("title").await?;
    assert_eq!(titles.len(), 2);
    for row in &titles {
        assert_eq!(row.channel_code.as_deref(), Some("default"));
        assert!(matches!(row.locale_code.as_deref(), Some("en" | "pl")));
    }
    let [active] = rows("active").await?.try_into().expect("one switch");
    assert_eq!(
        (
            active.value.as_str(),
            active.channel_code.as_deref(),
            active.locale_code.as_deref()
        ),
        ("1", Some("default"), None)
    );

    let english = PayGlocalConfig::for_scope(Some("default"), "en").await?;
    assert!(english.is_enabled());
    assert_eq!(english.title.as_deref(), Some("Card via PayGlocal"));
    assert_eq!(english.merchant_id.as_deref(), Some("panel_merchant"));
    assert_eq!(english.sort_order(), 3);
    assert_eq!(english.accepted_currencies(), ["USD"]);
    let credentials = english
        .credentials()
        .expect("the panel's ids and public key with the environment's private key");
    assert_eq!(credentials.public_key_id, "panel_public_kid");
    assert_eq!(
        PayGlocalConfig::for_scope(Some("default"), "pl")
            .await?
            .title
            .as_deref(),
        Some("Karta przez PayGlocal")
    );

    // Another channel has its own values; nothing saved for it, nothing offered there.
    create!(CoreConfig {
        code: format!("{KEY}.title"),
        value: "Other channel".to_owned(),
        channel_code: Some("other".to_owned()),
        locale_code: Some("en".to_owned()),
    })
    .await?;
    let other = PayGlocalConfig::for_scope(Some("other"), "en").await?;
    assert!(!other.is_enabled());
    assert_eq!(other.title.as_deref(), Some("Other channel"));
    assert_eq!(
        PayGlocalConfig::for_scope(Some("default"), "en")
            .await?
            .title
            .as_deref(),
        Some("Card via PayGlocal")
    );

    // Checkout offers the method with the panel's title and position.
    let shopper = Shopper::new(&app);
    shopper.prepare(&product, false).await?;
    let [method] = listed(&shopper).await.try_into().expect("listed once");
    assert_eq!(method["method_title"], "Card via PayGlocal");
    assert_eq!(method["description"], "Cards and wallets");
    assert_eq!(method["sort"], 3);

    // The form shows the saved values back, in their channel and locale.
    let page = app
        .get(format!("{FORM}?channel=default&locale=pl"))
        .with_session(session.clone())
        .await;
    page.assert_ok();
    page.assert_see("Karta przez PayGlocal");
    page.assert_see("panel_merchant");

    Ok(())
}

#[laravel::test(app = private_key_only)]
async fn the_panel_validates_the_section(app: Application) -> laravel::Result<()> {
    let session = admin_session().await?;

    let refused = save(
        &app,
        &session,
        "default",
        "en",
        json!({ "active": "1", "title": "", "accepted_currencies": "", "sort": "0" }),
    )
    .await;
    refused.assert_status(422);
    let errors = refused.json()["errors"].clone();
    // `required_if:active,1` of the title (as the original package declares it) names a field the
    // form does not have, so the core leaves the title optional, as it always has.
    for field in ["accepted_currencies", "sort"] {
        assert!(
            errors.get(format!("sales.payment_methods.payglocal.{field}")).is_some(),
            "{field} is refused: {errors}"
        );
    }
    assert!(rows("active").await?.is_empty(), "nothing is saved");

    // Switched off, the rest may stay empty.
    save(
        &app,
        &session,
        "default",
        "en",
        json!({ "active": "0", "title": "", "sort": "" }),
    )
    .await;
    assert!(rows("title").await?.iter().all(|row| row.value.is_empty()));

    Ok(())
}

#[laravel::test(app = switched_off_in_the_environment)]
async fn the_environment_takes_precedence_over_the_panel(app: Application) -> laravel::Result<()> {
    let product = product(&app, "40.00").await?;
    let session = admin_session().await?;

    save(&app, &session, "default", "en", panel_fields("Panel title"))
        .await
        .assert_redirect();

    let config = PayGlocalConfig::load().await?;
    assert!(
        !config.is_enabled(),
        "PAYGLOCAL_ENABLED=false wins over the panel's switch"
    );
    assert_eq!(config.merchant_id.as_deref(), Some("test_merchant"));
    assert_eq!(config.public_key_id.as_deref(), Some("test_public_kid"));
    assert_eq!(config.accepted_currencies(), ["USD", "INR"]);
    assert_eq!(
        config.title.as_deref(),
        Some("Panel title"),
        "the environment sets no title"
    );
    assert_eq!(config.sort_order(), 3);

    let shopper = Shopper::new(&app);
    shopper.prepare(&product, false).await?;
    assert!(listed(&shopper).await.is_empty());

    // Each field the environment sets says so in the form.
    let section = config::get("core")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item["key"] == KEY))
        .cloned()
        .unwrap();
    let info = |name: &str| {
        section["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["name"] == name)
            .map(|field| field["info"].as_str().unwrap_or_default().to_owned())
            .unwrap()
    };
    assert!(info("active").contains("PAYGLOCAL_ENABLED"));
    assert!(info("merchant_id").contains("PAYGLOCAL_MERCHANT_ID"));
    assert!(info("payglocal_public_key").contains("PAYGLOCAL_PUBLIC_KEY"));
    assert!(!info("title").contains("PAYGLOCAL_TITLE"));

    Ok(())
}

#[laravel::test(app = enabled_with_a_title)]
async fn the_form_never_shows_the_private_key(app: Application) -> laravel::Result<()> {
    let session = admin_session().await?;
    save(&app, &session, "default", "en", panel_fields("Panel title"))
        .await
        .assert_redirect();
    // A private key the original package's form saved stays unread and unshown.
    create!(CoreConfig {
        code: format!("{KEY}.{}", settings::LEGACY_PRIVATE_KEY),
        value: keys::stranger().private.clone(),
        channel_code: Some("default".to_owned()),
        locale_code: None,
    })
    .await?;

    let page = app.get(FORM).with_session(session).await;
    page.assert_ok();
    let body = page.text();
    for key in [&keys::merchant().private, &keys::stranger().private] {
        let line = key.lines().nth(1).expect("a PEM body line");
        assert!(!body.contains(line), "the page shows a private key");
    }
    assert!(!body.contains("merchant_private_key"));
    assert!(body.contains("payglocal_public_key"));
    assert!(body.contains("PAYGLOCAL_TITLE"), "the title's note names the variable");

    assert!(settings::holds_legacy_private_key().await?);
    let config = PayGlocalConfig::load().await?;
    assert_eq!(config.title.as_deref(), Some("PayGlocal from the environment"));
    let credentials = config.credentials().expect("the environment's key");
    let signed =
        rusty_register_payglocal::crypto::sign_request("x", &credentials.merchant_key, "kid", "m").expect("signs");
    let merchant_public = rusty_register_payglocal::crypto::PayGlocalKey::from_pem(&keys::merchant().public)
        .expect("the merchant's public key");
    assert!(
        rusty_register_payglocal::crypto::verify(&signed, &merchant_public).is_ok(),
        "the environment's key signs, not the stored one"
    );

    Ok(())
}

#[laravel::test(app = private_key_only)]
async fn without_the_environment_a_stored_private_key_is_not_used(_app: Application) -> laravel::Result<()> {
    create!(CoreConfig {
        code: format!("{KEY}.{}", settings::LEGACY_PRIVATE_KEY),
        value: keys::merchant().private.clone(),
        channel_code: Some("default".to_owned()),
        locale_code: None,
    })
    .await?;
    for (name, value) in [
        ("merchant_id", "panel_merchant".to_owned()),
        ("public_key_id", "kid".to_owned()),
        ("private_key_id", "kid".to_owned()),
        ("payglocal_public_key", keys::pay_glocal().public.clone()),
    ] {
        create!(CoreConfig {
            code: format!("{KEY}.{name}"),
            value,
            channel_code: Some("default".to_owned()),
            locale_code: None,
        })
        .await?;
    }

    let mut config = PayGlocalConfig::for_scope(Some("default"), "en").await?;
    config.merchant_private_key = None;
    assert!(matches!(config.credentials(), Err(CredentialsError::MissingSecret(_))));

    Ok(())
}
