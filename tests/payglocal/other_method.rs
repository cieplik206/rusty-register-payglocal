//! A payment method of another package, defined only here, for the tests that need a cart paid
//! with something other than PayGlocal: the methods side by side, and an order the original
//! package placed. The core ships no method of its own and the tests depend on no other plugin,
//! so this one stands in for them: paid outside the store, always available, declared offline in
//! its metadata and with a settings section of its own beside the plugin's.

use std::sync::Arc;

use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};
use rusty_register::support::core::config;
use rusty_register::support::routes;
use serde_json::{Value, json};

/// The method's code, unknown outside the tests.
pub const CODE: &str = "test_offline";

/// Its settings section in `config('core')`.
pub const KEY: &str = "sales.payment_methods.test_offline";

pub const TITLE: &str = "Test offline";

pub struct OtherMethodServiceProvider;

impl ServiceProvider for OtherMethodServiceProvider {
    fn register(&self, app: &mut Registrar) {
        gateways::register(app, Arc::new(OtherMethod));
    }

    /// Declares the method the way a package of the core does, and adds its section to the
    /// panel's configuration once, keeping every other section.
    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        config::set(
            &format!("payment_methods.{CODE}"),
            json!({ "title": TITLE, "offline": true }),
        );

        let mut sections = config::get("core")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !sections.iter().any(|section| section["key"] == KEY) {
            sections.push(json!({
                "key": KEY,
                "name": TITLE,
                "info": "",
                "sort": 90,
                "fields": [{
                    "name": "title",
                    "title": "Title",
                    "type": "text",
                    "default": TITLE,
                    "channel_based": true,
                    "locale_based": true,
                }],
            }));
            config::set("core", Value::Array(sections));
        }

        Ok(())
    }
}

/// Always available; the order is paid outside the store, so checkout confirms it at once.
struct OtherMethod;

impl Gateway for OtherMethod {
    fn code(&self) -> &str {
        CODE
    }

    fn is_available<'a>(&'a self, _cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async {
            Ok(Listing {
                title: TITLE.to_owned(),
                description: "A method of another package, in the tests only.".to_owned(),
                image: String::new(),
                sort: 1,
            })
        })
    }

    fn checkout_redirect<'a>(&'a self, _order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async { routes::url("shop.checkout.onepage.success", vec![]) })
    }
}
