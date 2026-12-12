//! When checkout offers PayGlocal: off when installed, never without usable keys or for a store
//! currency it does not accept, and only then accepted as the cart's payment. The core ships no
//! method of its own, so without PayGlocal checkout offers nothing, refuses any method and places
//! no order; another package's method (the tests' own) is listed and paid beside it.

use laravel::Application;
use laravel::testing::prelude::*;
use rusty_register::payment::gateways;
use rusty_register_payglocal::{CODE, PayGlocalConfig};

use crate::other_method;
use crate::support::{
    Shopper, beside_another_method, core_only, disabled, enabled, installed, other_currency, payglocal_envs, product,
    unusable_keys, without_keys,
};

/// The code of a method of a package that is not installed (the original store's cash on
/// delivery, now a plugin of its own).
const FOREIGN: &str = "cashondelivery";

/// Checkout lists no method, refuses PayGlocal and a method no package registered, and places no
/// order for the cart.
async fn offers_nothing(app: &Application) -> laravel::Result<()> {
    let product = product(app, "25.00").await?;
    let shopper = Shopper::new(app);

    let listed = shopper.prepare(&product, false).await?;
    assert!(listed.is_empty(), "no installed package offers a method: {listed:?}");

    refuses_without_an_order(app, &shopper, &[CODE, FOREIGN]).await?;
    app.assert_database_count("payglocal_payments", 0).await;
    app.assert_database_count("payglocal_attempts", 0).await;

    Ok(())
}

/// Each of `methods` is refused as the cart's payment, and submitting the cart places no order.
async fn refuses_without_an_order(app: &Application, shopper: &Shopper<'_>, methods: &[&str]) -> laravel::Result<()> {
    for method in methods {
        let chosen = shopper.choose(method).await;
        chosen.assert_status(403);
        assert!(
            chosen.json()["redirect_url"]
                .as_str()
                .is_some_and(|url| url.contains("/checkout/cart")),
            "{method}: back to the cart"
        );
    }
    app.assert_database_count("cart_payment", 0).await;

    let submitted = shopper.submit_order().await;
    submitted.assert_status(500);
    assert!(submitted.json()["redirect_url"].is_null(), "no payment page");
    app.assert_database_count("orders", 0).await;
    app.assert_database_count("order_payment", 0).await;

    Ok(())
}

#[laravel::test(app = core_only)]
async fn the_core_without_payment_packages_offers_no_method(app: Application) -> laravel::Result<()> {
    assert!(gateways::all().is_empty(), "the core registers no method of its own");
    assert!(gateways::find(CODE).is_none());

    let product = product(&app, "25.00").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product, false).await?;
    assert!(listed.is_empty(), "{listed:?}");

    refuses_without_an_order(&app, &shopper, &[CODE, FOREIGN]).await
}

#[laravel::test(app = installed)]
async fn reports_can_name_payments_without_a_stored_title(_app: Application) -> laravel::Result<()> {
    let core = rusty_register::support::core::load().await?;
    assert_eq!(
        rusty_register::payment::display_title(&core, "payglocal", None),
        "PayGlocal"
    );
    assert!(!rusty_register::payment::is_offline("payglocal"));
    Ok(())
}

#[laravel::test(app = installed)]
async fn an_installed_plugin_is_off_and_offers_nothing(app: Application) -> laravel::Result<()> {
    let config = PayGlocalConfig::load().await?;
    assert!(!config.is_enabled());
    assert!(config.is_sandbox(), "the sandbox is the default environment");
    assert!(!config.has_credentials());
    assert_eq!(config.accepted_currencies(), vec!["USD".to_owned()]);

    offers_nothing(&app).await
}

#[laravel::test(app = disabled)]
async fn a_configured_plugin_offers_nothing_until_enabled(app: Application) -> laravel::Result<()> {
    assert!(PayGlocalConfig::current().credentials().is_ok());

    offers_nothing(&app).await
}

#[laravel::test(app = without_keys)]
async fn an_enabled_plugin_without_its_private_key_offers_nothing(app: Application) -> laravel::Result<()> {
    offers_nothing(&app).await
}

#[laravel::test(app = unusable_keys)]
async fn an_enabled_plugin_whose_keys_cannot_be_used_offers_nothing(app: Application) -> laravel::Result<()> {
    assert!(PayGlocalConfig::current().credentials().is_err());

    offers_nothing(&app).await
}

#[laravel::test(app = other_currency)]
async fn a_store_currency_payglocal_does_not_accept_is_checked_before_listing(app: Application) -> laravel::Result<()> {
    offers_nothing(&app).await
}

#[laravel::test(app = enabled)]
async fn an_enabled_plugin_is_listed_with_its_title_logo_and_sort(app: Application) -> laravel::Result<()> {
    let product = product(&app, "25.00").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product, false).await?;
    assert_eq!(
        listed.iter().filter(|code| code.as_str() == CODE).count(),
        1,
        "{listed:?}"
    );

    let chosen = shopper.choose(CODE).await;
    chosen.assert_ok();

    let gateway = gateways::find(CODE).expect("the plugin registers payglocal");
    let listing = gateway.listing().await?;
    assert_eq!(listing.title, "PayGlocal");
    assert_eq!(
        listing.description,
        "Pay securely with your credit or debit card via PayGlocal."
    );
    assert!(
        listing.image.contains("/vendor/payglocal/images/payglocal.png"),
        "{}",
        listing.image
    );
    assert_eq!(listing.sort, 9);

    // The bundled logo is served by the plugin itself.
    let logo = app
        .get(laravel::url::vendor_asset("payglocal", "images/payglocal.png"))
        .await;
    logo.assert_ok();

    Ok(())
}

fn renamed() -> Application {
    crate::support::storefront(&[
        ("PAYGLOCAL_TITLE", "Card (PayGlocal)"),
        ("PAYGLOCAL_DESCRIPTION", "International cards"),
        ("PAYGLOCAL_SORT", "2"),
    ])
}

#[laravel::test(app = renamed)]
async fn the_listing_follows_the_settings(_app: Application) -> laravel::Result<()> {
    let listing = gateways::find(CODE).expect("registered").listing().await?;

    assert_eq!(listing.title, "Card (PayGlocal)");
    assert_eq!(listing.description, "International cards");
    assert_eq!(listing.sort, 2);

    Ok(())
}

fn sandbox_off() -> Application {
    crate::support::storefront(&[("PAYGLOCAL_SANDBOX", "false")])
}

#[laravel::test(app = sandbox_off)]
async fn the_environment_decides_the_api_host(_app: Application) -> laravel::Result<()> {
    assert_eq!(PayGlocalConfig::current().base_url(), "https://api.prod.payglocal.in");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_sandbox_is_payglocal_uat_and_currencies_ignore_case(_app: Application) -> laravel::Result<()> {
    let config = PayGlocalConfig::current();

    assert_eq!(config.base_url(), "https://api.uat.payglocal.in");
    assert_eq!(config.accepted_currencies(), vec!["USD".to_owned(), "INR".to_owned()]);
    assert!(config.accepts("usd"));
    assert!(config.accepts(" INR "));
    assert!(!config.accepts("EUR"));
    assert!(!config.accepts(""));

    let debug = format!("{config:?}");
    assert!(
        !debug.contains("PRIVATE KEY"),
        "the settings never print the keys: {debug}"
    );
    assert!(!debug.contains("test_merchant"), "{debug}");

    Ok(())
}

fn disabled_beside_another_method() -> Application {
    beside_another_method(&[("PAYGLOCAL_ENABLED", "false")])
}

#[laravel::test(app = disabled_beside_another_method)]
async fn a_disabled_plugin_leaves_the_other_methods_alone(app: Application) -> laravel::Result<()> {
    let product = product(&app, "25.00").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product, false).await?;
    assert_eq!(listed, [other_method::CODE], "only the other package's method");

    shopper.choose(CODE).await.assert_status(403);
    shopper.choose(FOREIGN).await.assert_status(403);
    app.assert_database_count("cart_payment", 0).await;

    // The shopper buys with the other method; PayGlocal records nothing.
    shopper.choose(other_method::CODE).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");
    app.assert_database_count("orders", 1).await;
    app.assert_database_count("payglocal_payments", 0).await;
    app.assert_database_count("payglocal_attempts", 0).await;

    Ok(())
}

fn enabled_beside_another_method() -> Application {
    beside_another_method(&[])
}

#[laravel::test(app = enabled_beside_another_method)]
async fn an_enabled_plugin_is_listed_beside_another_method_and_each_pays_its_own(
    app: Application,
) -> laravel::Result<()> {
    let product = product(&app, "25.00").await?;
    let shopper = Shopper::new(&app);

    let mut listed = shopper.prepare(&product, false).await?;
    listed.sort();
    assert_eq!(listed, [CODE, other_method::CODE], "each listed once");

    // Choosing PayGlocal first, then the other method: the cart pays with the last one chosen.
    shopper.choose(CODE).await.assert_ok();
    shopper.choose(other_method::CODE).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");

    let order = rusty_register::models::sales::Order::query()
        .first()
        .await?
        .expect("the order");
    let payment = rusty_register::models::sales::OrderPayment::query()
        .filter(rusty_register::models::sales::OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("its payment");
    assert_eq!(payment.method, other_method::CODE);
    app.assert_database_count("orders", 1).await;
    app.assert_database_count("payglocal_payments", 0).await;
    app.assert_database_count("payglocal_attempts", 0).await;

    Ok(())
}

/// The plugin's keys in the environment, its switch left to the panel.
fn switched_in_the_panel() -> Application {
    let envs: Vec<(String, String)> = payglocal_envs(&[])
        .into_iter()
        .filter(|(name, _)| name != "PAYGLOCAL_ENABLED")
        .collect();

    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(rusty_register_payglocal::PayGlocalServiceProvider);
        })
        .with_envs(envs)
        .create()
}

#[laravel::test(app = switched_in_the_panel)]
async fn a_method_switched_off_after_it_was_chosen_places_no_order(app: Application) -> laravel::Result<()> {
    use laravel::model::{create, update};
    use rusty_register::models::core::CoreConfig;

    let mut switch = create!(CoreConfig {
        code: "sales.payment_methods.payglocal.active".to_owned(),
        value: "1".to_owned(),
        channel_code: Some("default".to_owned()),
        locale_code: None,
    })
    .await?;

    let product = product(&app, "25.00").await?;
    let shopper = Shopper::new(&app);
    let listed = shopper.prepare(&product, false).await?;
    assert_eq!(listed, [CODE]);
    shopper.choose(CODE).await.assert_ok();
    app.assert_database_count("cart_payment", 1).await;

    // Switched off in the panel before the shopper places the order.
    update!(switch { value: "0".to_owned() }).await?;
    assert!(!PayGlocalConfig::load().await?.is_enabled());

    let submitted = shopper.submit_order().await;
    submitted.assert_status(500);
    app.assert_database_count("orders", 0).await;
    app.assert_database_count("payglocal_payments", 0).await;
    app.assert_database_count("payglocal_attempts", 0).await;

    Ok(())
}
