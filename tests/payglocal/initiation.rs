//! Starting the hosted checkout: one attempt for repeated and concurrent requests, a new attempt
//! after a refusal or a lost answer, and an old checkout asked about before it is replaced.

use laravel::testing::prelude::*;
use rusty_register_payglocal::models::PayGlocalPayment;
use serde_json::json;

use crate::pay_glocal::{Initiation, PayGlocal, REDIRECT_HOST};
use crate::support::{attempts_of, enabled, order_with, path_of, product};

#[laravel::test(app = enabled)]
async fn a_refused_initiation_lets_the_shopper_try_again_under_a_new_reference(
    app: Application,
) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    pay_glocal.answer_next(&[Initiation::Refuse]);
    let product = product(&app, "30.00").await?;
    let (shopper, page, _order, payment) = order_with(&app, &product).await?;

    let refused = shopper.get(&path_of(&page)).await;
    refused.assert_ok();
    refused.assert_see("data-payglocal-state=\"failed\"");
    refused.assert_see("data-payglocal-retry");
    let attempts = attempts_of(&payment).await?;
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].status, "failed");

    let retried = shopper.get(&path_of(&page)).await;
    retried.assert_status(303);
    assert!(
        retried
            .header("location")
            .unwrap_or_default()
            .starts_with(REDIRECT_HOST)
    );

    let attempts = attempts_of(&payment).await?;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1].status, "initiated");
    assert_ne!(attempts[0].merchant_txn_id, attempts[1].merchant_txn_id);
    assert_eq!(
        PayGlocalPayment::find_or_fail(payment.id).await?.current_attempt_id,
        Some(attempts[1].id)
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_lost_answer_or_an_unclear_one_starts_a_new_attempt_next_time(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    pay_glocal.answer_next(&[Initiation::LoseAnswer, Initiation::ServerError, Initiation::NoRedirect]);
    let product = product(&app, "30.00").await?;
    let (shopper, page, _order, payment) = order_with(&app, &product).await?;

    for _ in 0..3 {
        let response = shopper.get(&path_of(&page)).await;
        response.assert_ok();
        response.assert_see("data-payglocal-state=\"failed\"");
    }

    let statuses: Vec<String> = attempts_of(&payment)
        .await?
        .into_iter()
        .map(|attempt| attempt.status)
        .collect();
    assert_eq!(statuses, ["uncertain", "uncertain", "failed"]);

    let paying = shopper.get(&path_of(&page)).await;
    paying.assert_status(303);
    assert_eq!(attempts_of(&payment).await?.len(), 4);
    assert!(PayGlocalPayment::find_or_fail(payment.id).await?.paid_at.is_none());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn concurrent_requests_share_one_initiation(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "30.00").await?;
    let (shopper, page, _order, payment) = order_with(&app, &product).await?;
    let path = path_of(&page);

    let (first, second, third) = tokio::join!(shopper.get(&path), shopper.get(&path), shopper.get(&path));

    let mut redirected = 0;
    for response in [&first, &second, &third] {
        match response.status().as_u16() {
            303 => redirected += 1,
            200 => {
                response.assert_see("data-payglocal-state=\"waiting\"");
            }
            other => panic!("unexpected status {other}"),
        }
    }
    assert!(redirected >= 1);
    assert_eq!(pay_glocal.initiated().len(), 1, "only one request asked PayGlocal");
    assert_eq!(attempts_of(&payment).await?.len(), 1);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_old_checkout_is_asked_about_before_it_is_replaced(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "30.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product).await?;

    shopper.get(&path_of(&page)).await.assert_status(303);
    let [first] = pay_glocal.initiated().try_into().expect("one initiation");

    // Long after, the shopper opens the page again; PayGlocal says they paid meanwhile.
    pay_glocal.capture(&first, json!({}));
    app.travel(1.hours());

    let back = shopper.get(&path_of(&page)).await;
    back.assert_redirect_contains("/checkout/onepage/success");
    assert_eq!(pay_glocal.initiated().len(), 1, "no second checkout was started");
    crate::checkout::assert_settled(&order, &payment, &first.gid).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_abandoned_checkout_is_replaced_by_a_new_one(app: Application) -> laravel::Result<()> {
    let (pay_glocal, _http) = PayGlocal::install();
    let product = product(&app, "30.00").await?;
    let (shopper, page, _order, payment) = order_with(&app, &product).await?;

    shopper.get(&path_of(&page)).await.assert_status(303);
    let [first] = pay_glocal.initiated().try_into().expect("one initiation");
    pay_glocal.set_status(
        &first.gid,
        crate::pay_glocal::status_body(&first, "ABANDONED", json!({})),
    );
    app.travel(1.hours());

    let back = shopper.get(&path_of(&page)).await;
    back.assert_status(303);
    assert_eq!(pay_glocal.initiated().len(), 2);

    let statuses: Vec<String> = attempts_of(&payment)
        .await?
        .into_iter()
        .map(|attempt| attempt.status)
        .collect();
    assert_eq!(statuses, ["ABANDONED", "initiated"]);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_unknown_payment_page_is_not_found(app: Application) -> laravel::Result<()> {
    let (_pay_glocal, http) = PayGlocal::install();

    app.get("/payglocal/pay/not-a-reference").await.assert_status(404);
    app.get("/payglocal/return/not-a-reference").await.assert_status(404);
    http.assert_nothing_sent();

    Ok(())
}
