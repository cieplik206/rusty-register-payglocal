//! `payglocal:*` commands.

use laravel::console::{Console, command};

use crate::config::PayGlocalConfig;
use crate::{legacy_routes, settings};

/// Shows whether checkout can offer PayGlocal in the default channel, without printing a key or
/// any other secret.
#[command("payglocal:check")]
pub async fn check(console: &mut Console) -> laravel::Result<()> {
    let config = PayGlocalConfig::load().await?;
    let credentials = config.credentials();
    let currency = rusty_register::support::core::load().await?.base_currency_code();

    console.line(format!(
        "enabled: {}, available: {}",
        config.is_enabled(),
        config.is_enabled() && credentials.is_ok() && config.accepts(&currency)
    ));
    console.line(format!(
        "api: {} ({})",
        config.base_url(),
        if config.is_sandbox() { "sandbox" } else { "production" }
    ));
    console.line(format!(
        "accepted currencies: {}; store base currency: {currency} ({})",
        config.accepted_currencies().join(", "),
        if config.accepts(&currency) {
            "accepted"
        } else {
            "not accepted"
        }
    ));
    console.line(format!(
        "original URLs served by this plugin: {}",
        legacy_routes(&config)
    ));

    match credentials {
        Ok(_) => console.success("credentials: complete, both keys parse"),
        Err(error) => console.error(format!("credentials: {error}")),
    }

    if settings::holds_legacy_private_key().await? {
        console.error(format!(
            "The store's database still holds a merchant private key saved through the original package \
             ({}.{}). The plugin does not read it: put the key in PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE and \
             delete that setting.",
            settings::KEY,
            settings::LEGACY_PRIVATE_KEY
        ));
    }

    Ok(())
}
