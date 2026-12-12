//! The original package's URLs. The core no longer registers `/payglocal/callback`,
//! `/payglocal/success` and `/payglocal/webhook` itself, so the plugin serves them: a PayGlocal
//! dashboard pointing at the old webhook URL and a shopper coming back from a checkout started
//! before the upgrade still arrive, and an order the original package placed is recognised.

use laravel::model::update;
use laravel::testing::prelude::*;
use rusty_register::models::sales::OrderPayment;
use rusty_register_payglocal::{PayGlocalConfig, core_serves_legacy_routes, legacy_routes};
use serde_json::json;

use crate::checkout::assert_settled;
use crate::other_method;
use crate::pay_glocal::{self, PayGlocal};
use crate::support::{Shopper, beside_another_method, enabled, order_with, path_of, post_webhook, product};

#[laravel::test(app = enabled)]
async fn the_original_urls_are_served_by_the_plugin(app: Application) -> laravel::Result<()> {
    assert!(
        !core_serves_legacy_routes(),
        "the core no longer names the original package's routes"
    );
    assert!(legacy_routes(&PayGlocalConfig::current()), "so the plugin serves them");
    println!("LEGACY mode=served-by-plugin");

    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "75.25").await?;
    let (shopper, page, order, payment) = order_with(&app, &product).await?;
    shopper.get(&path_of(&page)).await.assert_status(303);
    let [initiated] = pay_glocal.initiated().try_into().expect("one initiation");
    pay_glocal.capture(&initiated, json!({}));
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    // The old success URL leads to the payment's return page, without settling anything.
    let success = shopper
        .get(&format!(
            "/payglocal/success?merchantTxnId={}",
            initiated.merchant_txn_id
        ))
        .await;
    success.assert_redirect_contains(&format!("/payglocal/return/{}", payment.reference));

    // The old webhook URL settles the order.
    let webhook = post_webhook(&app, "/payglocal/webhook", &token).await;
    webhook.assert_ok();
    assert_eq!(webhook.json()["status"], "order_paid");
    assert_settled(&order, &payment, &initiated.gid).await?;

    // The old callback URL takes a token about any payment.
    let callback = app
        .post("/payglocal/callback")
        .form(json!({ "x-gl-token": token }))
        .await;
    callback.assert_status(303);
    assert!(
        callback
            .header("location")
            .is_some_and(|url| url.ends_with(&format!("/payglocal/return/{}", payment.reference)))
    );

    Ok(())
}

fn with_another_method() -> Application {
    beside_another_method(&[])
}

#[laravel::test(app = with_another_method)]
async fn an_order_the_original_package_created_is_recognised_by_its_webhook(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "10.00").await?;

    // An order of the original package: placed when it was paid, its cart in the reference, and
    // no payment of this plugin. Checkout places it with the tests' other method, and its payment
    // is then recorded as the original package recorded it.
    let shopper = Shopper::new(&app);
    shopper.prepare(&product, false).await?;
    shopper.choose(other_method::CODE).await.assert_ok();
    shopper.place_order().await?;
    let order = rusty_register::models::sales::Order::query()
        .order_by(rusty_register::models::sales::Order::id.desc())
        .first()
        .await?
        .expect("the order");
    let mut order_payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("its payment");
    update!(order_payment {
        method: "payglocal".to_owned()
    })
    .await?;

    let legacy_reference = format!("PGL{}TABCDEFGHIJ", order.cart_id.unwrap());
    let token = pay_glocal::token(&json!({ "merchantTxnId": legacy_reference, "gid": "gl_o-legacy" }));

    let webhook = post_webhook(&app, "/payglocal/notifications", &token).await;
    webhook.assert_ok();
    assert_eq!(webhook.json()["status"], "order_already_exists");
    assert_eq!(webhook.json()["order_id"], order.id);
    assert_eq!(pay_glocal.status_calls(), 0, "nothing is settled again");
    app.assert_database_count("payglocal_payments", 0).await;

    Ok(())
}

fn forced_off() -> Application {
    crate::support::storefront(&[("PAYGLOCAL_LEGACY_ROUTES", "false")])
}

#[laravel::test(app = forced_off)]
async fn the_original_urls_can_be_switched_off(_app: Application) -> laravel::Result<()> {
    assert!(!legacy_routes(&PayGlocalConfig::current()));

    Ok(())
}
