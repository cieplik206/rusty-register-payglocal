//! `GET /payglocal/return/{reference}`: where the shopper lands after PayGlocal's hosted checkout.
//! Only PayGlocal's status API can tell that the order is paid; the return itself, and anything
//! in its query, settles nothing.

use laravel::prelude::*;
use rusty_register::models::sales::Order;
use serde_json::json;

use super::{payment_of, to_success};
use crate::lang;
use crate::models::{AttemptState, PayGlocalAttempt, PayGlocalPayment};
use crate::payments::{payable_attempts, refresh};

pub async fn show(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(&reference).await?;
    let payment = refresh(&payment, "return").await?;

    if payment.is_paid() {
        return to_success(&session, payment.order_key());
    }

    let current = match payment.current_attempt_id {
        Some(id) => PayGlocalAttempt::find(id).await?,
        None => None,
    };

    let state = match current.as_ref().map(PayGlocalAttempt::state) {
        Some(AttemptState::Sending) => "waiting",
        Some(AttemptState::Reported(status)) if status.is_successful() => "waiting",
        Some(state) if state.is_payable() => "pending",
        _ => "failed",
    };

    page(&payment, state, current.and_then(|attempt| attempt.redirect_url)).await
}

/// The payment page in one of its states: `waiting` (refreshes itself), `pending` (the shopper
/// may go back to PayGlocal), `failed` (the shopper may pay again) or `unavailable`.
pub async fn page(payment: &PayGlocalPayment, state: &str, redirect_url: Option<String>) -> laravel::Result<Response> {
    let order = Order::find_or_fail(payment.order_key()).await?;
    let can_retry = state != "unavailable" && payable_attempts(payment.id).await?.is_empty() || state == "failed";

    let message = match state {
        "waiting" | "pending" => lang::get("app.response.payment-pending"),
        "unavailable" => lang::get("app.pay.unavailable"),
        _ => lang::get("app.response.payment-failed"),
    };

    Ok(view(
        "payglocal::pay",
        json!({
            "lang": lang::all(),
            "state": state,
            "title": lang::get_with("app.pay.title", &[("order", &order.increment_id)]),
            "amount": format!("{} {}", payment.amount, payment.currency),
            "message": message,
            "check_url": route!(show, payment.reference.as_str())?,
            "pay_url": route!(super::pay::show, payment.reference.as_str())?,
            "redirect_url": redirect_url.filter(|_| state == "pending"),
            "can_retry": can_retry && state != "unavailable",
            "cart_url": rusty_register::support::routes::url("shop.checkout.cart.index", vec![])?,
        }),
    )
    .into_response())
}
