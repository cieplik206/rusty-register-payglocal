//! Settling a payment: only a capture PayGlocal's status API reports for this merchant, this
//! attempt, the order's amount and currency settles it, and only once, whichever of the callback,
//! the webhook and the return first learns of it.

use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderComment};
use rusty_register_payglocal::models::PayGlocalPayment;
use serde_json::{Value, json};

use crate::checkout::assert_settled;
use crate::pay_glocal::{self, Initiated, PayGlocal};
use crate::support::{
    attempts_of, enabled, events_of, evidence, invoices_of, order_with, path_of, post_callback, post_webhook, product,
    transactions_of,
};

/// An order whose hosted checkout was started; the shopper is at PayGlocal.
async fn at_pay_glocal(
    app: &Application,
    price: &str,
) -> laravel::Result<(
    PayGlocal,
    laravel::http::client::HttpFake,
    Order,
    PayGlocalPayment,
    Initiated,
)> {
    let (pay_glocal, http) = PayGlocal::install();
    let product = product(app, price).await?;
    let (shopper, page, order, payment) = order_with(app, &product).await?;
    shopper.get(&path_of(&page)).await.assert_status(303);
    let [initiated] = pay_glocal.initiated().try_into().expect("one initiation");

    Ok((pay_glocal, http, order, payment, initiated))
}

/// Nothing is settled: the payment awaits, no invoice, no transaction, the order still pending.
async fn assert_not_settled(order: &Order, payment: &PayGlocalPayment) -> laravel::Result<()> {
    let payment = PayGlocalPayment::find_or_fail(payment.id).await?;
    assert!(!payment.is_paid(), "{payment:?}");
    assert!(payment.paid_attempt_id.is_none());
    assert!(transactions_of(order).await?.is_empty());
    assert!(invoices_of(order).await?.is_empty());
    assert_eq!(
        Order::find_or_fail(order.id).await?.status.as_deref(),
        Some(Order::STATUS_PENDING_PAYMENT)
    );

    Ok(())
}

async fn comments_of(order: &Order) -> laravel::Result<Vec<String>> {
    Ok(OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?
        .into_iter()
        .map(|comment| comment.comment)
        .collect())
}

#[laravel::test(app = enabled)]
async fn duplicate_callbacks_and_webhooks_settle_the_order_once(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    pay_glocal.capture(&initiated, json!({}));
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    post_callback(&app, &payment.reference, &token).await.assert_status(303);
    post_callback(&app, &payment.reference, &token).await.assert_status(303);

    for path in ["/payglocal/notifications", "/payglocal/notifications"] {
        let webhook = post_webhook(&app, path, &token).await;
        webhook.assert_ok();
        assert_eq!(webhook.json()["status"], "order_already_exists");
        assert_eq!(webhook.json()["order_id"], order.id);
    }

    assert_settled(&order, &payment, &initiated.gid).await?;
    let paid_comments = comments_of(&order)
        .await?
        .into_iter()
        .filter(|comment| comment.starts_with("Paid with PayGlocal"))
        .count();
    assert_eq!(paid_comments, 1);
    evidence("duplicates", &order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_callback_and_a_webhook_arriving_together_settle_the_order_once(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    pay_glocal.capture(&initiated, json!({}));
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    let (callback, webhook, webhook_again) = tokio::join!(
        post_callback(&app, &payment.reference, &token),
        post_webhook(&app, "/payglocal/notifications", &token),
        post_webhook(&app, "/payglocal/notifications", &token),
    );
    callback.assert_status(303);
    webhook.assert_ok();
    webhook_again.assert_ok();

    let answers: Vec<Value> = vec![webhook.json()["status"].clone(), webhook_again.json()["status"].clone()];
    assert!(
        answers
            .iter()
            .all(|status| status == "order_paid" || status == "order_already_exists"),
        "{answers:?}"
    );

    assert_settled(&order, &payment, &initiated.gid).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_token_payglocal_did_not_sign_settles_nothing(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    pay_glocal.capture(&initiated, json!({}));
    let forged = pay_glocal::forged_token(&pay_glocal::claims(&initiated));
    let calls = pay_glocal.status_calls();

    post_callback(&app, &payment.reference, &forged)
        .await
        .assert_status(303);
    post_callback(&app, &payment.reference, "forged")
        .await
        .assert_status(303);
    let webhook = post_webhook(&app, "/payglocal/notifications", &forged).await;
    webhook.assert_ok();
    assert_eq!(webhook.json()["status"], "transaction_not_found");

    assert_eq!(
        pay_glocal.status_calls(),
        calls,
        "a forged token never reaches the status API"
    );
    assert_not_settled(&order, &payment).await?;
    app.assert_database_has(
        "payglocal_events",
        json!({ "kind": "webhook", "outcome": "invalid_token" }),
    )
    .await;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_status_short_of_capture_settles_nothing(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    // The token says captured, PayGlocal's status API says otherwise: PayGlocal is believed.
    let webhook = post_webhook(&app, "/payglocal/notifications", &token).await;
    assert_eq!(webhook.json()["status"], "payment_not_confirmed");
    assert_eq!(attempts_of(&payment).await?[0].status, "INPROGRESS");

    pay_glocal.set_status(
        &initiated.gid,
        pay_glocal::status_body(&initiated, "ISSUER_DECLINE", json!({})),
    );
    post_callback(&app, &payment.reference, &token).await.assert_status(303);
    assert_eq!(attempts_of(&payment).await?[0].status, "ISSUER_DECLINE");

    assert_not_settled(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_capture_of_another_amount_currency_account_or_transaction_is_not_settled(
    app: Application,
) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    for (overrides, reason) in [
        (json!({ "Amount": "63.99" }), "captured 63.99 USD instead of 64.00 USD"),
        (json!({ "Amount": null }), "reports no amount"),
        (json!({ "txnCurrency": "INR" }), "charged in INR instead of USD"),
        (json!({ "txnCurrency": null }), "reports no currency"),
        (
            json!({ "merchantTxnId": "PGLO999TOTHERONE" }),
            "names merchant transaction PGLO999TOTHERONE",
        ),
        (json!({ "gid": "gl_o-other" }), "names PayGlocal transaction gl_o-other"),
        (
            json!({ "x-gl-merchantId": "another_merchant" }),
            "another merchant account",
        ),
    ] {
        pay_glocal.capture(&initiated, overrides);
        let webhook = post_webhook(&app, "/payglocal/notifications", &token).await;
        webhook.assert_ok();
        assert_eq!(webhook.json()["status"], "payment_not_confirmed");

        let comments = comments_of(&order).await?;
        assert!(
            comments.iter().any(|comment| comment.contains(reason)),
            "{reason}: {comments:?}"
        );
        assert_not_settled(&order, &payment).await?;
    }

    // A token about another merchant account or transaction is ignored before PayGlocal is asked.
    pay_glocal.capture(&initiated, json!({}));
    let calls = pay_glocal.status_calls();
    for change in [
        json!({ "x-gl-merchantId": "another_merchant" }),
        json!({ "gid": "gl_o-other" }),
    ] {
        let mut claims = pay_glocal::claims(&initiated);
        for (key, value) in change.as_object().unwrap() {
            claims[key] = value.clone();
        }
        let webhook = post_webhook(&app, "/payglocal/notifications", &pay_glocal::token(&claims)).await;
        assert_eq!(webhook.json()["status"], "payment_not_confirmed");
    }
    assert_eq!(pay_glocal.status_calls(), calls);
    assert_not_settled(&order, &payment).await?;

    // The capture PayGlocal reports correctly settles it.
    let webhook = post_webhook(&app, "/payglocal/notifications", &token).await;
    assert_eq!(webhook.json()["status"], "order_paid");
    assert_settled(&order, &payment, &initiated.gid).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_unreachable_status_api_asks_payglocal_to_retry_the_webhook(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http, order, payment, initiated) = at_pay_glocal(&app, "64.00").await?;
    pay_glocal.capture(&initiated, json!({}));
    pay_glocal.set_unreachable(true);
    let token = pay_glocal::token(&pay_glocal::claims(&initiated));

    let webhook = post_webhook(&app, "/payglocal/notifications", &token).await;
    webhook.assert_status(500);
    assert_eq!(webhook.json()["status"], "error");
    post_callback(&app, &payment.reference, &token).await.assert_status(303);
    assert_not_settled(&order, &payment).await?;

    pay_glocal.set_unreachable(false);
    let retried = post_webhook(&app, "/payglocal/notifications", &token).await;
    retried.assert_ok();
    assert_eq!(retried.json()["status"], "order_paid");
    assert_settled(&order, &payment, &initiated.gid).await?;

    let outcomes: Vec<String> = events_of(&order)
        .await?
        .into_iter()
        .map(|event| event.outcome)
        .collect();
    assert!(outcomes.contains(&"status_unavailable".to_owned()), "{outcomes:?}");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_browser_coming_back_proves_nothing_by_itself(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "64.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product).await?;
    shopper.get(&path_of(&page)).await.assert_status(303);
    let [initiated] = pay_glocal.initiated().try_into().expect("one initiation");

    // Back from PayGlocal, with whatever the query says, before PayGlocal reports a capture.
    let back = shopper
        .get(&format!(
            "/payglocal/return/{}?status=SENT_FOR_CAPTURE&gid={}",
            payment.reference, initiated.gid
        ))
        .await;
    back.assert_ok();
    back.assert_see("data-payglocal-state=\"pending\"");
    back.assert_see("data-payglocal-continue");
    assert_not_settled(&order, &payment).await?;

    // Once PayGlocal reports the capture, the return page settles it through the status API.
    pay_glocal.capture(&initiated, json!({}));
    let back = shopper.get(&format!("/payglocal/return/{}", payment.reference)).await;
    back.assert_redirect_contains("/checkout/onepage/success");
    assert_settled(&order, &payment, &initiated.gid).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_second_captured_checkout_of_a_paid_order_is_left_for_a_refund(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "64.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product).await?;

    shopper.get(&path_of(&page)).await.assert_status(303);
    let [first] = pay_glocal.initiated().try_into().expect("one initiation");
    pay_glocal.set_status(&first.gid, pay_glocal::status_body(&first, "ABANDONED", json!({})));
    app.travel(1.hours());
    shopper.get(&path_of(&page)).await.assert_status(303);
    let second = pay_glocal.initiated()[1].clone();

    // Both checkouts end up captured: the second settles the order, the first is reported.
    pay_glocal.capture(&second, json!({}));
    post_webhook(
        &app,
        "/payglocal/notifications",
        &pay_glocal::token(&pay_glocal::claims(&second)),
    )
    .await
    .assert_ok();
    pay_glocal.capture(&first, json!({}));
    let late = post_webhook(
        &app,
        "/payglocal/notifications",
        &pay_glocal::token(&pay_glocal::claims(&first)),
    )
    .await;
    assert_eq!(late.json()["status"], "order_already_exists");

    assert_settled(&order, &payment, &second.gid).await?;
    let comments = comments_of(&order).await?;
    assert!(
        comments
            .iter()
            .any(|comment| comment.contains(&first.gid) && comment.contains("refund")),
        "{comments:?}"
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_token_for_an_unknown_transaction_is_ignored(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let calls = pay_glocal.status_calls();

    let webhook = post_webhook(
        &app,
        "/payglocal/notifications",
        &pay_glocal::token(&json!({ "merchantTxnId": "PGLO1TNOTHINGHERE", "gid": "gl_x" })),
    )
    .await;
    webhook.assert_ok();
    assert_eq!(webhook.json()["status"], "transaction_not_found");
    assert_eq!(pay_glocal.status_calls(), calls);

    Ok(())
}
