//! PayGlocal's hosted checkout for Rusty Register, under the original method code `payglocal`.
//! Off until switched on with `PAYGLOCAL_ENABLED` or in the admin panel; see the README.
//!
//! ```no_run
//! # use laravel::Application;
//! Application::configure().with_providers(|providers| {
//!     providers.add(rusty_register::RustyRegisterServiceProvider);
//!     providers.add(rusty_register_payglocal::PayGlocalServiceProvider);
//! });
//! ```

pub mod client;
pub mod config;
mod console;
pub mod crypto;
pub mod gateway;
pub mod http;
pub mod lang;
pub mod models;
pub mod money;
pub mod payments;
pub mod settings;
pub mod status;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::support::core::config as core_config;

pub use config::PayGlocalConfig;
pub use status::PayGlocalPaymentStatus;

/// The payment method code the cart, the order's payment and the original package use.
pub const CODE: &str = "payglocal";

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the `payglocal` method with checkout, and the plugin's tables, pages, callback and
/// webhook endpoints, views, translations, logo, settings form and the `payglocal:check` command.
pub struct PayGlocalServiceProvider;

impl ServiceProvider for PayGlocalServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        app.views().namespace("payglocal", laravel::embed!("resources/views"));

        let legacy = legacy_routes(app.config().section::<PayGlocalConfig>());
        app.routing()
            .web(move |route| http::routes(route, legacy))
            .assets("payglocal", laravel::embed!("public"));

        gateway::register(app);
    }

    /// Adds the method's settings form to the admin panel's configuration.
    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        let config = PayGlocalConfig::current();
        settings::merge_into_core(&config);

        let key = "payment_methods.payglocal.title";
        if core_config::get(key).is_none() {
            let title = config
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or("PayGlocal");
            core_config::set(key, title.into());
        }

        Ok(())
    }
}

/// Whether the plugin serves the original package's `/payglocal/callback`, `/payglocal/success`
/// and `/payglocal/webhook`: as `PAYGLOCAL_LEGACY_ROUTES` says, else once the core no longer
/// names them among its own routes.
pub fn legacy_routes(config: &PayGlocalConfig) -> bool {
    config.legacy_routes.unwrap_or_else(|| !core_serves_legacy_routes())
}

/// The core still registers the original package's routes itself.
pub fn core_serves_legacy_routes() -> bool {
    rusty_register::routes::names::NAMED_ROUTES
        .iter()
        .any(|(name, _, _)| name.starts_with("payglocal."))
}
