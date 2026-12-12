//! `POST /payglocal/notifications` (and the original `/payglocal/webhook`): PayGlocal's
//! server-to-server notification with a signed `x-gl-token`. The payment is confirmed with
//! PayGlocal's status API; a status that cannot be read answers 500 so that PayGlocal retries.

use laravel::prelude::*;
use rusty_register::models::sales::{Order, OrderPayment};
use serde_json::{Value, json};

use super::{Verified, record_event, verified};
use crate::CODE;
use crate::client::text;
use crate::payments::{Confirmation, confirm, legacy_cart_id};

pub async fn store(request: Request) -> laravel::Result<Response> {
    let (status, body) = notify(&request).await?;

    Ok((status, Json(body)).into_response())
}

/// The webhook's answer.
pub async fn notify(request: &Request) -> laravel::Result<(StatusCode, Value)> {
    let Some(Verified {
        claims,
        attempt,
        config,
    }) = verified(request).await?
    else {
        record_event("webhook", None, None, "invalid_token").await?;
        return Ok((StatusCode::OK, json!({ "status": "transaction_not_found" })));
    };

    let merchant_txn_id = text(claims.get("merchantTxnId")).unwrap_or_default();

    let Some(attempt) = attempt else {
        // A payment of the original package, whose order was created when it was paid.
        if let Some(order) = legacy_order(&merchant_txn_id).await? {
            record_event("webhook", None, Some(&claims), "legacy_order").await?;
            return Ok((
                StatusCode::OK,
                json!({ "status": "order_already_exists", "order_id": order.id }),
            ));
        }

        record_event("webhook", None, Some(&claims), "unknown_transaction").await?;
        return Ok((StatusCode::OK, json!({ "status": "transaction_not_found" })));
    };

    let confirmation = match confirm(&config, &attempt, Some(&claims), "webhook").await {
        Ok(confirmation) => confirmation,
        Err(error) => {
            tracing::warn!(attempt = attempt.id, %error, "payglocal: status unavailable for a webhook");
            record_event("webhook", Some(&attempt), Some(&claims), "status_unavailable").await?;
            return Ok((StatusCode::INTERNAL_SERVER_ERROR, json!({ "status": "error" })));
        }
    };

    record_event("webhook", Some(&attempt), Some(&claims), confirmation.as_str()).await?;

    Ok((
        StatusCode::OK,
        match confirmation {
            Confirmation::Settled { order_id } => json!({ "status": "order_paid", "order_id": order_id }),
            Confirmation::AlreadyPaid { order_id } => json!({ "status": "order_already_exists", "order_id": order_id }),
            _ => json!({ "status": "payment_not_confirmed" }),
        },
    ))
}

/// The order the original package created for the cart a legacy `merchantTxnId` names, when it
/// was paid with PayGlocal.
pub async fn legacy_order(merchant_txn_id: &str) -> laravel::Result<Option<Order>> {
    let Some(cart_id) = legacy_cart_id(merchant_txn_id) else {
        return Ok(None);
    };
    let Ok(cart_id) = i32::try_from(cart_id) else {
        return Ok(None);
    };

    let Some(order) = Order::query().filter(Order::cart_id.eq(cart_id)).first().await? else {
        return Ok(None);
    };

    let paid_with = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .map(|payment| payment.method);

    Ok((paid_with.as_deref() == Some(CODE)).then_some(order))
}
