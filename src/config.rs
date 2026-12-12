//! The method's settings: the `PAYGLOCAL_*` environment first, then what the admin saved in the
//! panel for the channel and locale (see [`crate::settings`]), then the defaults. The plugin stays
//! out of checkout until it is switched on, every credential is set and both keys parse.
//!
//! The merchant's private key is read only from the environment (or a file it names), never from
//! the store's database. No credential is logged: the section's `Debug` leaves them out.

use laravel::config::Section;
use laravel::time::ExactDuration;

use rusty_register::models::core::Channel;
use rusty_register::models::sales::Order;
use rusty_register::support::core;

use crate::crypto::{KeyError, MerchantKey, PayGlocalKey};
use crate::settings;

/// PayGlocal's sandbox host.
pub const SANDBOX_URL: &str = "https://api.uat.payglocal.in";

/// PayGlocal's production host.
pub const PRODUCTION_URL: &str = "https://api.prod.payglocal.in";

/// The currencies taken when `PAYGLOCAL_ACCEPTED_CURRENCIES` is not set, as the original
/// package's default configuration.
pub const DEFAULT_ACCEPTED_CURRENCIES: &str = "USD";

/// Where checkout lists the method when nothing sets it, as the original package's default.
pub const DEFAULT_SORT: i64 = 9;

/// PayGlocal's API, the merchant's credentials and how checkout presents the method.
#[derive(Clone, Section)]
pub struct PayGlocalConfig {
    /// Offer PayGlocal at checkout at all. Unset: the panel's switch, off by default.
    #[env("PAYGLOCAL_ENABLED")]
    pub enabled: Option<bool>,
    /// Talk to PayGlocal's UAT (sandbox) environment rather than to production. Unset: the
    /// panel's switch, on by default.
    #[env("PAYGLOCAL_SANDBOX")]
    pub sandbox: Option<bool>,
    /// The API base URL, when it is neither production nor the sandbox (a local test double).
    #[env("PAYGLOCAL_API_URL")]
    pub api_url: Option<String>,
    /// The merchant id of the PayGlocal dashboard (My Account).
    #[env("PAYGLOCAL_MERCHANT_ID")]
    pub merchant_id: Option<String>,
    /// The key id of PayGlocal's public key, which requests are encrypted for.
    #[env("PAYGLOCAL_PUBLIC_KEY_ID")]
    pub public_key_id: Option<String>,
    /// The key id of the merchant's private key, which requests are signed with.
    #[env("PAYGLOCAL_PRIVATE_KEY_ID")]
    pub private_key_id: Option<String>,
    /// PayGlocal's public key as PEM text (`\n` escapes are accepted), or the path of a PEM file.
    #[env("PAYGLOCAL_PUBLIC_KEY")]
    pub public_key: Option<String>,
    #[env("PAYGLOCAL_PUBLIC_KEY_FILE")]
    pub public_key_file: Option<String>,
    /// The merchant's RSA private key as PEM text (PKCS#8 or PKCS#1), or the path of a PEM file.
    #[env("PAYGLOCAL_MERCHANT_PRIVATE_KEY")]
    pub merchant_private_key: Option<String>,
    #[env("PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE")]
    pub merchant_private_key_file: Option<String>,
    /// The store currencies PayGlocal may charge in, comma separated (`USD,INR`).
    #[env("PAYGLOCAL_ACCEPTED_CURRENCIES")]
    pub accepted_currencies: Option<String>,
    /// The method's title and description at checkout; the translations when unset.
    #[env("PAYGLOCAL_TITLE")]
    pub title: Option<String>,
    #[env("PAYGLOCAL_DESCRIPTION")]
    pub description: Option<String>,
    /// The method's logo at checkout; the bundled PayGlocal logo when unset.
    #[env("PAYGLOCAL_IMAGE_URL")]
    pub image_url: Option<String>,
    /// Where checkout lists the method among the others; 9 when unset.
    #[env("PAYGLOCAL_SORT")]
    pub sort: Option<i64>,
    /// How long to wait for PayGlocal's API.
    #[env("PAYGLOCAL_TIMEOUT", seconds, default = 20)]
    pub timeout: ExactDuration,
    /// Serve the original package's `/payglocal/callback`, `/payglocal/success` and
    /// `/payglocal/webhook` URLs. Unset: served once the core no longer registers them itself.
    #[env("PAYGLOCAL_LEGACY_ROUTES")]
    pub legacy_routes: Option<bool>,
}

impl std::fmt::Debug for PayGlocalConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PayGlocalConfig")
            .field("enabled", &self.enabled)
            .field("sandbox", &self.sandbox)
            .field("api_url", &self.api_url)
            .field("accepted_currencies", &self.accepted_currencies)
            .field("credentials", &self.has_credentials())
            .finish_non_exhaustive()
    }
}

/// The credentials a request is encrypted, signed and verified with, all present and parsed.
#[derive(Clone)]
pub struct Credentials {
    pub merchant_id: String,
    pub public_key_id: String,
    pub private_key_id: String,
    pub pay_glocal_key: PayGlocalKey,
    pub merchant_key: MerchantKey,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Credentials").finish_non_exhaustive()
    }
}

/// Why the credentials cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CredentialsError {
    #[error("PayGlocal is missing {0} (or its setting in the panel).")]
    Missing(&'static str),
    #[error("PayGlocal is missing {0}, which is read only from the environment.")]
    MissingSecret(&'static str),
    #[error("The PayGlocal key file {0} cannot be read.")]
    Unreadable(&'static str),
    #[error("PayGlocal's public key cannot be used: {0}")]
    PayGlocalKey(KeyError),
    #[error("The merchant's private key cannot be used: {0}")]
    MerchantKey(KeyError),
}

impl PayGlocalConfig {
    /// The environment's settings alone, as the application loaded them.
    pub fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    /// The settings for the request's channel and locale.
    pub async fn load() -> laravel::Result<Self> {
        let core = core::load().await?;

        Self::for_scope(core.requested_channel_code().as_deref(), &core.requested_locale_code()).await
    }

    /// The settings for the channel the order was placed in.
    pub async fn for_order(order: &Order) -> laravel::Result<Self> {
        let channel = match order.channel_id {
            Some(id) => Channel::query()
                .filter(Channel::id.eq(id))
                .first()
                .await?
                .map(|channel| channel.code),
            None => None,
        };
        let core = core::load().await?;
        let channel = channel.or_else(|| core.requested_channel_code());

        Self::for_scope(channel.as_deref(), &core.requested_locale_code()).await
    }

    /// The environment's settings, completed with what the panel saved for the channel and
    /// locale.
    pub async fn for_scope(channel: Option<&str>, locale: &str) -> laravel::Result<Self> {
        let stored = settings::stored(channel, locale).await?;
        let mut config = Self::current().with_stored(&stored);

        if filled(&Self::current().image_url).is_none()
            && let Some(path) = stored.get("image").and_then(|path| filled(&Some(path.clone())))
        {
            config.image_url = Some(laravel::storage::url(&path).await?);
        }

        Ok(config)
    }

    /// Fills what the environment leaves unset from the panel's values (`active`, `sandbox`,
    /// `sort` and the original package's other codes). The image is left out: it is a stored
    /// file, which [`Self::for_scope`] turns into a URL.
    pub fn with_stored(mut self, stored: &std::collections::HashMap<String, String>) -> Self {
        let value = |name: &str| {
            stored
                .get(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let fill = |target: &mut Option<String>, name: &str| {
            if filled(target).is_none() {
                *target = value(name);
            }
        };

        if self.enabled.is_none() {
            self.enabled = value("active").map(|value| truthy(&value));
        }
        if self.sandbox.is_none() {
            self.sandbox = value("sandbox").map(|value| truthy(&value));
        }
        if self.sort.is_none() {
            self.sort = value("sort").and_then(|value| value.parse().ok());
        }
        fill(&mut self.title, "title");
        fill(&mut self.description, "description");
        fill(&mut self.merchant_id, "merchant_id");
        fill(&mut self.public_key_id, "public_key_id");
        fill(&mut self.private_key_id, "private_key_id");
        if filled(&self.public_key).is_none() && filled(&self.public_key_file).is_none() {
            self.public_key = value("payglocal_public_key");
        }
        fill(&mut self.accepted_currencies, "accepted_currencies");

        self
    }

    /// Whether checkout may offer the method: switched on in the environment or the panel.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(false)
    }

    /// Whether requests go to PayGlocal's UAT environment.
    pub fn is_sandbox(&self) -> bool {
        self.sandbox.unwrap_or(true)
    }

    /// Where checkout lists the method.
    pub fn sort_order(&self) -> i64 {
        self.sort.unwrap_or(DEFAULT_SORT)
    }

    /// The API host of the configured environment.
    pub fn base_url(&self) -> String {
        match filled(&self.api_url) {
            Some(url) => url.trim_end_matches('/').to_owned(),
            None if self.is_sandbox() => SANDBOX_URL.to_owned(),
            None => PRODUCTION_URL.to_owned(),
        }
    }

    /// The configured currencies, trimmed and upper case, `USD` when unset.
    pub fn accepted_currencies(&self) -> Vec<String> {
        let configured = self
            .accepted_currencies
            .clone()
            .unwrap_or_else(|| DEFAULT_ACCEPTED_CURRENCIES.to_owned());

        let mut currencies: Vec<String> = Vec::new();
        for code in configured.split(',').map(|code| code.trim().to_ascii_uppercase()) {
            if !code.is_empty() && !currencies.contains(&code) {
                currencies.push(code);
            }
        }
        currencies
    }

    /// Whether PayGlocal may charge in the currency, regardless of case.
    pub fn accepts(&self, currency: &str) -> bool {
        let currency = currency.trim().to_ascii_uppercase();

        !currency.is_empty() && self.accepted_currencies().contains(&currency)
    }

    /// Every credential is set, whether or not the keys parse.
    pub fn has_credentials(&self) -> bool {
        filled(&self.merchant_id).is_some()
            && filled(&self.public_key_id).is_some()
            && filled(&self.private_key_id).is_some()
            && (filled(&self.public_key).is_some() || filled(&self.public_key_file).is_some())
            && (filled(&self.merchant_private_key).is_some() || filled(&self.merchant_private_key_file).is_some())
    }

    /// The credentials, read and parsed: both keys must be RSA keys of at least 2048 bits.
    pub fn credentials(&self) -> Result<Credentials, CredentialsError> {
        let merchant_id = filled(&self.merchant_id).ok_or(CredentialsError::Missing("PAYGLOCAL_MERCHANT_ID"))?;
        let public_key_id = filled(&self.public_key_id).ok_or(CredentialsError::Missing("PAYGLOCAL_PUBLIC_KEY_ID"))?;
        let private_key_id =
            filled(&self.private_key_id).ok_or(CredentialsError::Missing("PAYGLOCAL_PRIVATE_KEY_ID"))?;

        let public_pem = pem(
            &self.public_key,
            &self.public_key_file,
            "PAYGLOCAL_PUBLIC_KEY",
            "PAYGLOCAL_PUBLIC_KEY_FILE",
        )?;
        let private_pem = pem(
            &self.merchant_private_key,
            &self.merchant_private_key_file,
            "PAYGLOCAL_MERCHANT_PRIVATE_KEY",
            "PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE",
        )
        .map_err(|error| match error {
            CredentialsError::Missing(name) => CredentialsError::MissingSecret(name),
            other => other,
        })?;

        Ok(Credentials {
            merchant_id,
            public_key_id,
            private_key_id,
            pay_glocal_key: PayGlocalKey::from_pem(&public_pem).map_err(CredentialsError::PayGlocalKey)?,
            merchant_key: MerchantKey::from_pem(&private_pem).map_err(CredentialsError::MerchantKey)?,
        })
    }

    /// PayGlocal's public key alone, which is all that verifying a token needs.
    pub fn pay_glocal_key(&self) -> Result<PayGlocalKey, CredentialsError> {
        let public_pem = pem(
            &self.public_key,
            &self.public_key_file,
            "PAYGLOCAL_PUBLIC_KEY",
            "PAYGLOCAL_PUBLIC_KEY_FILE",
        )?;

        PayGlocalKey::from_pem(&public_pem).map_err(CredentialsError::PayGlocalKey)
    }
}

/// The PEM inline, or else read from the file; inline `\n` escapes become line breaks, as a
/// single-line environment variable holds them.
fn pem(
    inline: &Option<String>,
    file: &Option<String>,
    inline_name: &'static str,
    file_name: &'static str,
) -> Result<String, CredentialsError> {
    if let Some(inline) = filled(inline) {
        return Ok(inline.replace("\\n", "\n"));
    }

    let path = filled(file).ok_or(CredentialsError::Missing(inline_name))?;

    std::fs::read_to_string(path).map_err(|_| CredentialsError::Unreadable(file_name))
}

/// PHP's truthiness of a stored text, as the panel saves a switch (`"1"` or `"0"`).
fn truthy(value: &str) -> bool {
    !matches!(value.trim(), "" | "0" | "false")
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
