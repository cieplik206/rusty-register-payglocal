//! `payglocal` in the core's payment gateway registry (`rusty_register::payment::gateways`).
//! Registered whenever the provider is; checkout lists it only while it is switched on (in the
//! environment or the panel), the credentials are complete and parse, and the cart's store
//! currency is accepted.

use std::sync::Arc;

use laravel::container::Registrar;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};

use crate::config::PayGlocalConfig;
use crate::{CODE, lang, payments};

pub fn register(app: &Registrar) {
    gateways::register(app, Arc::new(PayGlocalGateway));
}

/// PayGlocal as the core's checkout sees it.
pub struct PayGlocalGateway;

impl Gateway for PayGlocalGateway {
    fn code(&self) -> &str {
        CODE
    }

    fn is_available<'a>(&'a self, cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async move { is_available(cart).await })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async move {
            let config = PayGlocalConfig::load().await?;

            Ok(Listing {
                title: filled(&config.title).unwrap_or_else(|| lang::get("app.title")),
                description: filled(&config.description).unwrap_or_else(|| lang::get("app.description")),
                image: filled(&config.image_url)
                    .unwrap_or_else(|| laravel::url::vendor_asset("payglocal", "images/payglocal.png")),
                sort: config.sort_order(),
            })
        })
    }

    /// The order's local payment page; PayGlocal is called there, outside the core's transaction.
    fn checkout_redirect<'a>(&'a self, order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async move { payments::open(order).await })
    }
}

/// Switched on, holding usable credentials, and the cart is charged in an accepted currency.
pub async fn is_available(cart: &Cart) -> laravel::Result<bool> {
    let config = PayGlocalConfig::load().await?;

    if !config.is_enabled() {
        return Ok(false);
    }

    if let Err(error) = config.credentials() {
        tracing::warn!(%error, "payglocal: not offered, the credentials cannot be used");
        return Ok(false);
    }

    let Some(model) = cart.get_cart().await? else {
        return Ok(false);
    };

    let currency = match model.base_currency_code.as_deref().map(str::trim) {
        Some(code) if !code.is_empty() => code.to_owned(),
        _ => rusty_register::support::core::load().await?.base_currency_code(),
    };

    Ok(config.accepts(&currency))
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
