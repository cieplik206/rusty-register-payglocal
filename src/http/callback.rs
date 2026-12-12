//! `POST /payglocal/callback/{reference}`: the shopper's browser posting PayGlocal's signed
//! `x-gl-token` back from the hosted checkout. It runs without a session; the payment is
//! confirmed with PayGlocal's status API and the shopper sent on to the return page, which shows
//! the outcome. A token that does not verify settles nothing.

use laravel::prelude::*;

use super::{Verified, payment_of, record_event, verified};
use crate::payments::confirm;

pub async fn store(Params(reference): Params<String>, request: Request) -> laravel::Result<Response> {
    let payment = payment_of(&reference).await?;

    settle_from(&request, Some(payment.id), "callback").await?;

    Ok(Redirect::to(route!(super::returns::show, payment.reference.as_str())?)
        .status(303)
        .into_response())
}

/// Confirms the attempt the verified token names, when it belongs to `payment_id` (any payment
/// when `None`). Returns the reference of the attempt's payment.
pub async fn settle_from(request: &Request, payment_id: Option<i64>, kind: &str) -> laravel::Result<Option<String>> {
    let Some(Verified {
        claims,
        attempt,
        config,
    }) = verified(request).await?
    else {
        record_event(kind, None, None, "invalid_token").await?;
        return Ok(None);
    };

    let Some(attempt) = attempt.filter(|attempt| payment_id.is_none_or(|id| attempt.payment_id == id)) else {
        record_event(kind, None, Some(&claims), "unknown_transaction").await?;
        return Ok(None);
    };

    let outcome = match confirm(&config, &attempt, Some(&claims), kind).await {
        Ok(confirmation) => confirmation.as_str(),
        Err(error) => {
            tracing::warn!(attempt = attempt.id, %error, "payglocal: status unavailable for a callback");
            "status_unavailable"
        }
    };
    record_event(kind, Some(&attempt), Some(&claims), outcome).await?;

    let payment = crate::models::PayGlocalPayment::find_or_fail(attempt.payment_id).await?;

    Ok(Some(payment.reference))
}
