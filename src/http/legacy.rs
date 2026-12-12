//! The original package's URLs, served once the core no longer registers them (see
//! [`crate::legacy_routes`]): `POST /payglocal/callback`, `GET /payglocal/success` and
//! `POST /payglocal/webhook`. A PayGlocal dashboard pointing its webhook at the old URL, and a
//! shopper coming back from a checkout started before the upgrade, still arrive somewhere.

use laravel::prelude::*;

use super::to_cart;
use crate::lang;
use crate::payments::attempt_of;

/// The query PayGlocal's original callback redirected with.
#[laravel::query]
pub struct SuccessQuery {
    #[serde(rename = "merchantTxnId")]
    pub merchant_txn_id: Option<String>,
}

/// `POST /payglocal/callback`: as the per-payment callback, for a token about any payment.
pub async fn callback(request: Request) -> laravel::Result<Response> {
    match super::callback::settle_from(&request, None, "callback").await? {
        Some(reference) => Ok(Redirect::to(route!(super::returns::show, reference.as_str())?)
            .status(303)
            .into_response()),
        None => Ok(Redirect::to(rusty_register::support::routes::url(
            "shop.checkout.cart.index",
            vec![],
        )?)
        .status(303)
        .into_response()),
    }
}

/// `GET /payglocal/success?merchantTxnId=…`: the return page of the payment the reference names.
/// For a reference of the original package, whose order was created when it was paid, the
/// shopper is told the payment went through; the order itself is not shown to whoever types a
/// reference. Settles nothing.
pub async fn success(Query(query): Query<SuccessQuery>, session: Session) -> laravel::Result<Response> {
    let merchant_txn_id = query.merchant_txn_id.unwrap_or_default();

    if let Some(attempt) = attempt_of(&merchant_txn_id).await? {
        let payment = crate::models::PayGlocalPayment::find_or_fail(attempt.payment_id).await?;
        return Ok(Redirect::to(route!(super::returns::show, payment.reference.as_str())?).into_response());
    }

    match super::webhook::legacy_order(&merchant_txn_id).await? {
        Some(_) => {
            session.flash("success", lang::get("app.response.payment-success"));
            Ok(rusty_register::support::routes::redirect("shop.home.index")?.into_response())
        }
        None => to_cart(&session, lang::get("app.response.payment-failed")),
    }
}

/// `POST /payglocal/webhook`.
pub async fn webhook(request: Request) -> laravel::Result<Response> {
    super::webhook::store(request).await
}
