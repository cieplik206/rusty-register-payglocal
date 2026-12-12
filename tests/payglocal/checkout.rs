//! Paying with PayGlocal through the storefront's checkout: the order placed once by the core,
//! the hosted checkout started from the plugin's page, and the order settled once PayGlocal's
//! status API confirms the capture.

use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderPayment};
use rusty_register_payglocal::models::{PayGlocalAttempt, PayGlocalPayment};
use serde_json::json;

use crate::pay_glocal::{self, PayGlocal, REDIRECT_HOST};
use crate::support::{
    Shopper, attempts_of, enabled, events_of, evidence, invoices_of, order_of, order_with, path_of, post_callback,
    product, transactions_of,
};

/// The order is paid: the payment, the attempt, one invoice, one transaction of PayGlocal's
/// capture, the order processing and its payment's details.
pub async fn assert_settled(order: &Order, payment: &PayGlocalPayment, gid: &str) -> laravel::Result<()> {
    let payment = PayGlocalPayment::find_or_fail(payment.id).await?;
    assert!(payment.is_paid(), "{payment:?}");
    assert!(payment.paid_at.is_some());

    let attempt = PayGlocalAttempt::find_or_fail(payment.paid_attempt_id.expect("the paying attempt")).await?;
    assert_eq!(attempt.gid.as_deref(), Some(gid));
    assert_eq!(attempt.status, "SENT_FOR_CAPTURE");

    let order = Order::find_or_fail(order.id).await?;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));

    let transactions = transactions_of(&order).await?;
    assert_eq!(transactions.len(), 1, "{transactions:?}");
    let transaction = &transactions[0];
    assert_eq!(transaction.transaction_id, gid);
    assert_eq!(transaction.status.as_deref(), Some("SENT_FOR_CAPTURE"));
    assert_eq!(transaction.r#type.as_deref(), Some("payglocal"));
    assert_eq!(transaction.payment_method.as_deref(), Some("payglocal"));
    assert_eq!(transaction.amount, order.base_grand_total);
    assert_eq!(
        transaction.data.as_ref().map(|data| data["data"]["gid"].clone()),
        Some(json!(gid))
    );

    let invoices = invoices_of(&order).await?;
    assert_eq!(invoices.len(), 1);
    assert_eq!(transaction.invoice_id, invoices[0].id);

    let order_payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(order_payment.method, "payglocal");
    let additional = order_payment.additional.unwrap_or_default();
    assert_eq!(additional["payglocal_gid"], gid);
    assert_eq!(additional["payglocal_merchant_txn_id"], attempt.merchant_txn_id);
    assert_eq!(additional["payglocal_status"], "SENT_FOR_CAPTURE");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_cart_is_paid_through_the_hosted_checkout_and_settled_by_the_callback(
    app: Application,
) -> laravel::Result<()> {
    let (pay_glocal, http) = PayGlocal::install();
    let product = product(&app, "103.50").await?;

    let (shopper, page, order, payment) = order_with(&app, &product).await?;

    // The core placed the order once and the plugin answered with a stable local page; nothing
    // went to PayGlocal while the order was being placed.
    assert!(path_of(&page).starts_with("/payglocal/pay/"), "{page}");
    http.assert_nothing_sent();
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(payment.amount, "103.50");
    assert_eq!(payment.currency, "USD");
    assert_eq!(payment.state, "awaiting");
    assert_eq!(
        Order::query()
            .filter(Order::cart_id.eq(order.cart_id.unwrap()))
            .count()
            .await?,
        1
    );

    // The shopper is sent to PayGlocal's hosted checkout.
    let to_pay_glocal = shopper.get(&path_of(&page)).await;
    to_pay_glocal.assert_status(303);
    let location = to_pay_glocal.header("location").unwrap_or_default().to_owned();
    assert!(location.starts_with(REDIRECT_HOST), "{location}");

    let [initiated] = pay_glocal.initiated().try_into().expect("one initiation");
    assert_eq!(initiated.payload["paymentData"]["totalAmount"], "103.50");
    assert_eq!(initiated.payload["paymentData"]["txnCurrency"], "USD");
    assert_eq!(initiated.payload["paymentData"]["billingData"]["firstName"], "Asha");
    assert_eq!(
        initiated.payload["paymentData"]["billingData"]["emailId"],
        "shopper@example.test"
    );
    assert_eq!(initiated.payload["paymentData"]["billingData"]["addressCountry"], "IN");
    assert!(
        initiated.payload["merchantCallbackURL"]
            .as_str()
            .is_some_and(|url| url.ends_with(&format!("/payglocal/callback/{}", payment.reference))),
        "{}",
        initiated.payload
    );
    assert_eq!(initiated.header["kid"], "test_public_kid");
    assert_eq!(initiated.header["issued-by"], "test_merchant");
    assert_eq!(pay_glocal.refused_signatures(), 0);

    let [attempt] = attempts_of(&payment).await?.try_into().expect("one attempt");
    assert_eq!(attempt.status, "initiated");
    assert_eq!(attempt.merchant_txn_id, initiated.merchant_txn_id);
    assert_eq!(attempt.gid.as_deref(), Some(initiated.gid.as_str()));
    assert!(attempt.merchant_txn_id.starts_with(&format!("PGLO{}T", order.id)));

    // Coming back to the page sends the shopper to the same checkout, without a new initiation.
    let again = shopper.get(&path_of(&page)).await;
    again.assert_status(303);
    assert_eq!(again.header("location"), Some(location.as_str()));
    assert_eq!(pay_glocal.initiated().len(), 1);

    // The shopper pays; PayGlocal posts its signed token back through the browser.
    pay_glocal.capture(&initiated, json!({}));
    let callback = post_callback(
        &app,
        &payment.reference,
        &pay_glocal::token(&pay_glocal::claims(&initiated)),
    )
    .await;
    callback.assert_status(303);
    assert!(
        callback
            .header("location")
            .is_some_and(|url| url.ends_with(&format!("/payglocal/return/{}", payment.reference))),
        "{:?}",
        callback.header("location")
    );
    assert!(
        callback.cookie(&app.config().session.cookie).is_none(),
        "the callback starts no session"
    );

    assert_settled(&order, &payment, &initiated.gid).await?;

    // The return page shows the confirmation of the order.
    let back = shopper.get(&format!("/payglocal/return/{}", payment.reference)).await;
    back.assert_redirect_contains("/checkout/onepage/success");

    let events = events_of(&order).await?;
    assert!(
        events
            .iter()
            .any(|event| event.kind == "callback" && event.outcome == "settled"),
        "{events:?}"
    );
    evidence("cart-callback", &order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_repeated_order_submission_keeps_one_order_and_one_payment(app: Application) -> laravel::Result<()> {
    let (_pay_glocal, http) = PayGlocal::install();
    let product = product(&app, "20.00").await?;
    let shopper = Shopper::new(&app);
    shopper.prepare(&product, false).await?;
    shopper.choose("payglocal").await.assert_ok();

    let first = shopper.place_order().await?;
    let (order, payment) = order_of(&first).await?;

    // The cart became the order: a second submission does not place another one.
    let second = shopper
        .post_json(
            &rusty_register::support::routes::url("shop.checkout.onepage.orders.store", vec![])?,
            json!({}),
        )
        .await;
    let redirect = second.json()["data"]["redirect_url"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(!redirect.contains("/payglocal/pay/") || redirect == first, "{redirect}");

    assert_eq!(
        Order::query()
            .filter(Order::cart_id.eq(order.cart_id.unwrap()))
            .count()
            .await?,
        1
    );
    assert_eq!(
        PayGlocalPayment::query()
            .filter(PayGlocalPayment::order_id.eq(order.id as i32))
            .count()
            .await?,
        1
    );
    let again = rusty_register_payglocal::payments::open(&order).await?;
    assert!(
        again.ends_with(&format!("/payglocal/pay/{}", payment.reference)),
        "the core's repeated call gives the same page: {again}"
    );
    assert_eq!(
        PayGlocalPayment::find_or_fail(payment.id).await?.reference,
        payment.reference
    );
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_product_bought_now_is_paid_with_payglocal(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "49.99").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product, true).await?;
    assert!(listed.contains(&"payglocal".to_owned()), "{listed:?}");
    shopper.choose("payglocal").await.assert_ok();
    let page = shopper.place_order().await?;
    assert!(page.contains("buy_now="), "checkout keeps the buy now token: {page}");

    let (order, payment) = order_of(&page).await?;
    let cart = rusty_register::models::checkout::Cart::find_or_fail(order.cart_id.unwrap() as u32).await?;
    assert_eq!(cart.is_buy_now, Some(true));
    assert_eq!(payment.amount, "49.99");

    shopper.get(&path_of(&page)).await.assert_status(303);
    let [initiated] = pay_glocal.initiated().try_into().expect("one initiation");
    assert_eq!(initiated.payload["paymentData"]["totalAmount"], "49.99");

    // The webhook settles it while the shopper never comes back.
    pay_glocal.capture(&initiated, json!({}));
    let webhook = crate::support::post_webhook(
        &app,
        "/payglocal/notifications",
        &pay_glocal::token(&pay_glocal::claims(&initiated)),
    )
    .await;
    webhook.assert_ok();
    assert_eq!(webhook.json()["status"], "order_paid");
    assert_eq!(webhook.json()["order_id"], order.id);

    assert_settled(&order, &payment, &initiated.gid).await?;
    evidence("buy-now-webhook", &order, &payment).await?;

    Ok(())
}
