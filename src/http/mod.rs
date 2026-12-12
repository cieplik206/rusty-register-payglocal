//! The shopper's pages, PayGlocal's callback and webhook, under `/payglocal`.

pub mod callback;
pub mod legacy;
pub mod pay;
pub mod returns;
pub mod webhook;

use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;
use laravel::session::StartSession;
use rusty_register::http::middleware::shop::shop;
use serde_json::Value;

use crate::models::{PayGlocalAttempt, PayGlocalEvent, PayGlocalPayment};
use crate::{crypto, lang};

/// The plugin's routes; `legacy` adds the original package's URLs.
pub fn routes(route: &mut Router, legacy: bool) {
    route.middleware(shop).group(|route| {
        route
            .get("/payglocal/pay/{reference}", pay::show)
            .middleware(Throttle::per_minute(20).bucket("payglocal-pay"));
        route.get("/payglocal/return/{reference}", returns::show);
    });

    // PayGlocal posts these: no session, no CSRF token; the signature is checked instead.
    route
        .post("/payglocal/callback/{reference}", callback::store)
        .without_middleware::<StartSession>()
        .without_middleware::<PreventRequestForgery>();
    route
        .post("/payglocal/notifications", webhook::store)
        .without_middleware::<StartSession>()
        .without_middleware::<PreventRequestForgery>();

    if legacy {
        route
            .post("/payglocal/callback", legacy::callback)
            .without_middleware::<StartSession>()
            .without_middleware::<PreventRequestForgery>();
        route
            .post("/payglocal/webhook", legacy::webhook)
            .without_middleware::<StartSession>()
            .without_middleware::<PreventRequestForgery>();
        route.middleware(shop).group(|route| {
            route.get("/payglocal/success", legacy::success);
        });
    }
}

/// The payment a link names, or a 404.
async fn payment_of(reference: &str) -> laravel::Result<PayGlocalPayment> {
    PayGlocalPayment::query()
        .filter(PayGlocalPayment::reference.eq(reference))
        .first()
        .await?
        .or_abort(404)
}

/// The storefront's order confirmation, which shows the order flashed to it.
fn to_success(session: &Session, order_id: u32) -> laravel::Result<Response> {
    session.flash("order_id", order_id);
    session.flash("success", lang::get("app.response.payment-success"));

    Ok(rusty_register::support::routes::redirect("shop.checkout.onepage.success")?.into_response())
}

/// The cart, with the message flashed as an error.
fn to_cart(session: &Session, message: String) -> laravel::Result<Response> {
    session.flash("error", message);

    Ok(rusty_register::support::routes::redirect("shop.checkout.cart.index")?.into_response())
}

/// The token PayGlocal posted: the `x-gl-token` form or JSON field, the `x-gl-token` header, or
/// the raw body.
fn token_of(request: &Request) -> Option<String> {
    let body = request
        .content()
        .map(|body| String::from_utf8_lossy(body).trim().to_owned());

    let from_body = body.as_deref().and_then(|body| {
        if body.starts_with('{') {
            serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|json| json.get("x-gl-token").and_then(Value::as_str).map(str::to_owned))
        } else if body.contains('=') {
            form_field(body, "x-gl-token")
        } else {
            Some(body.to_owned())
        }
    });

    from_body
        .or_else(|| request.header("x-gl-token").map(str::to_owned))
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
}

/// A token PayGlocal signed, the attempt it names and the settings it was verified with.
pub struct Verified {
    pub claims: Value,
    pub attempt: Option<PayGlocalAttempt>,
    pub config: crate::PayGlocalConfig,
}

/// The posted token, verified with PayGlocal's key of the channel whose order its attempt pays
/// (the request's channel for a transaction the plugin does not know). `None` when there is no
/// token or PayGlocal did not sign it with that key. Nothing the token says is trusted before it
/// verifies: it only picks the key.
async fn verified(request: &Request) -> laravel::Result<Option<Verified>> {
    let Some(token) = token_of(request) else {
        return Ok(None);
    };

    let named = crypto::unverified_parts(&token)
        .ok()
        .and_then(|(_, claims)| crate::client::text(claims.get("merchantTxnId")));
    let attempt = match named {
        Some(merchant_txn_id) => crate::payments::attempt_of(&merchant_txn_id).await?,
        None => None,
    };
    let config = match &attempt {
        Some(attempt) => crate::payments::config_of(&PayGlocalPayment::find_or_fail(attempt.payment_id).await?).await?,
        None => crate::PayGlocalConfig::load().await?,
    };

    let key = match config.pay_glocal_key() {
        Ok(key) => key,
        Err(error) => {
            tracing::error!(%error, "payglocal: a token arrived without a usable PayGlocal key");
            return Ok(None);
        }
    };

    match crypto::verify(&token, &key) {
        Ok(claims) => Ok(Some(Verified {
            claims,
            attempt,
            config,
        })),
        Err(error) => {
            tracing::warn!(%error, "payglocal: a token that does not verify was refused");
            Ok(None)
        }
    }
}

/// One field of an `application/x-www-form-urlencoded` body.
fn form_field(body: &str, name: &str) -> Option<String> {
    body.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (percent_decode(key) == name).then(|| percent_decode(value))
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => match (
                bytes.get(index + 1).and_then(|byte| (*byte as char).to_digit(16)),
                bytes.get(index + 2).and_then(|byte| (*byte as char).to_digit(16)),
            ) {
                (Some(high), Some(low)) => {
                    decoded.push((high * 16 + low) as u8);
                    index += 2;
                }
                _ => decoded.push(b'%'),
            },
            byte => decoded.push(byte),
        }
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// Records what a callback, webhook or return did.
async fn record_event(
    kind: &str,
    attempt: Option<&crate::models::PayGlocalAttempt>,
    claims: Option<&Value>,
    outcome: &str,
) -> laravel::Result<()> {
    let claim = |key: &str| {
        claims
            .and_then(|claims| crate::client::text(claims.get(key)))
            .map(|value| value.chars().take(64).collect::<String>())
    };

    laravel::model::create!(PayGlocalEvent {
        kind: kind.to_owned(),
        attempt_id: attempt.map(|attempt| attempt.id),
        order_id: attempt.map(|attempt| attempt.order_id),
        merchant_txn_id: claim("merchantTxnId").or_else(|| attempt.map(|attempt| attempt.merchant_txn_id.clone())),
        gid: claim("gid"),
        status: claim("status").map(|status| status.chars().take(32).collect::<String>()),
        outcome: outcome.chars().take(40).collect::<String>(),
    })
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_form_field() {
        assert_eq!(
            form_field("a=1&x-gl-token=abc.def.ghi", "x-gl-token").as_deref(),
            Some("abc.def.ghi")
        );
        assert_eq!(form_field("x-gl-token=a%2Eb+c", "x-gl-token").as_deref(), Some("a.b c"));
        assert_eq!(form_field("x-gl-token=50%", "x-gl-token").as_deref(), Some("50%"));
        assert_eq!(form_field("other=1", "x-gl-token"), None);
    }
}
