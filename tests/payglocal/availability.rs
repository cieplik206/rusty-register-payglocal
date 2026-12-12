//! When checkout offers PayGlocal: off when installed, never without usable keys or for a store
//! currency it does not accept, and only then accepted as the cart's payment.

use laravel::testing::prelude::*;
use rusty_register::payment::gateways;
use rusty_register_payglocal::{CODE, PayGlocalConfig};

use crate::support::{Shopper, disabled, enabled, installed, other_currency, product, unusable_keys, without_keys};

async fn offers_nothing(app: &Application) -> laravel::Result<()> {
    let product = product(app, "25.00").await?;
    let shopper = Shopper::new(app);

    let listed = shopper.prepare(&product, false).await?;
    assert!(!listed.contains(&CODE.to_owned()), "{listed:?}");
    assert!(
        listed.contains(&"cashondelivery".to_owned()),
        "the core's methods stay: {listed:?}"
    );

    shopper.choose(CODE).await.assert_status(403);

    // The shopper can still buy with another method.
    shopper.choose("cashondelivery").await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");
    app.assert_database_count("payglocal_payments", 0).await;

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
