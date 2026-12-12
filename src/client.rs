//! PayGlocal's API: starting a hosted checkout (`POST /gl/v1/payments/initiate/paycollect`,
//! encrypted and signed) and reading a transaction's status from the URL PayGlocal gave for it.
//! Every request goes through Laravel's HTTP client, which tests fake.

use laravel::http::client;
use serde_json::{Map, Value};

use crate::config::{Credentials, PayGlocalConfig};
use crate::crypto;

/// Where PayGlocal starts a hosted checkout.
pub const INITIATE_PATH: &str = "/gl/v1/payments/initiate/paycollect";

/// What PayGlocal answered to an initiation it accepted.
#[derive(Clone, Debug, PartialEq)]
pub struct Initiated {
    pub gid: Option<String>,
    pub redirect_url: String,
    pub status_url: Option<String>,
}

/// Why an initiation gave no hosted checkout to send the shopper to.
#[derive(Debug, thiserror::Error)]
pub enum InitiateError {
    /// PayGlocal refused the request, or accepted it with nowhere to send the shopper.
    #[error("PayGlocal refused the initiation: {0}")]
    Refused(String),
    /// No answer, or one that says nothing: PayGlocal may have started a checkout no one will see.
    #[error("PayGlocal's answer to the initiation is unknown: {0}")]
    Uncertain(String),
    /// The request could not be encrypted or signed.
    #[error("The initiation could not be sealed: {0}")]
    Crypto(String),
}

/// Why a status could not be read.
#[derive(Debug, thiserror::Error)]
#[error("PayGlocal's status is unavailable: {0}")]
pub struct StatusUnavailable(pub String);

/// A client of the configured environment with the merchant's credentials.
pub struct PayGlocal {
    base_url: String,
    timeout: laravel::time::ExactDuration,
    credentials: Credentials,
}

impl PayGlocal {
    pub fn new(config: &PayGlocalConfig, credentials: Credentials) -> Self {
        Self {
            base_url: config.base_url(),
            timeout: config.timeout,
            credentials,
        }
    }

    /// `initiatePayment`: the payload encrypted into a JWE body, sent with the JWS of its digest
    /// as `x-gl-token-external`.
    pub async fn initiate(&self, payload: &Value) -> Result<Initiated, InitiateError> {
        let credentials = &self.credentials;
        let jwe = crypto::encrypt(
            payload,
            &credentials.pay_glocal_key,
            &credentials.public_key_id,
            &credentials.merchant_id,
        )
        .map_err(InitiateError::Crypto)?;
        let jws = crypto::sign_request(
            &jwe,
            &credentials.merchant_key,
            &credentials.private_key_id,
            &credentials.merchant_id,
        )
        .map_err(InitiateError::Crypto)?;

        let response = client::post(format!("{}{INITIATE_PATH}", self.base_url))
            .header("x-gl-token-external", jws)
            .accept_json()
            .timeout(self.timeout)
            .body(jwe, "text/plain")
            .await
            .map_err(|error| InitiateError::Uncertain(error.to_string()))?;

        let status = response.status().as_u16();

        if response.failed() {
            return Err(if (400..500).contains(&status) && status != 408 && status != 429 {
                InitiateError::Refused(format!("HTTP {status}"))
            } else {
                InitiateError::Uncertain(format!("HTTP {status}"))
            });
        }

        let Ok(body) = response.json::<Value>() else {
            return Err(InitiateError::Uncertain("the answer is not JSON".to_owned()));
        };

        let data = body
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);

        let Some(redirect_url) = text(data.get("redirectUrl")) else {
            return Err(InitiateError::Refused("no redirect URL".to_owned()));
        };

        Ok(Initiated {
            gid: text(body.get("gid")).or_else(|| text(data.get("gid"))),
            redirect_url,
            status_url: text(data.get("statusUrl")),
        })
    }
}

/// `getTransactionStatus($statusUrl)`: the body PayGlocal's status URL answers with.
pub async fn status(config: &PayGlocalConfig, status_url: &str) -> Result<Value, StatusUnavailable> {
    let response = client::get(status_url)
        .accept_json()
        .timeout(config.timeout)
        .await
        .map_err(|error| StatusUnavailable(error.to_string()))?;

    if response.failed() {
        return Err(StatusUnavailable(format!("HTTP {}", response.status().as_u16())));
    }

    response
        .json::<Value>()
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| StatusUnavailable("the answer is not a JSON object".to_owned()))
}

/// A filled string, or a number written as one.
pub fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// `$response['data'][$key] ?? $response[$key] ?? null`.
pub fn reported<'a>(response: &'a Value, key: &str) -> Option<&'a Value> {
    response
        .get("data")
        .and_then(|data| data.get(key))
        .filter(|value| !value.is_null())
        .or_else(|| response.get(key).filter(|value| !value.is_null()))
}

/// `getCapturedAmount($response)`: the amount PayGlocal reports having taken.
pub fn captured_amount(response: &Value) -> Option<&Value> {
    ["Amount", "amount", "totalAmount"]
        .into_iter()
        .find_map(|key| reported(response, key))
}

/// `getCapturedCurrency($response)`: the currency PayGlocal reports having charged in, upper case.
pub fn captured_currency(response: &Value) -> Option<String> {
    ["txnCurrency", "currency"]
        .into_iter()
        .find_map(|key| text(reported(response, key)))
        .map(|currency| currency.to_ascii_uppercase())
}

/// The merchant account a status response or token names, when it names one.
pub fn reported_merchant(response: &Value) -> Option<String> {
    ["x-gl-merchantId", "merchantId"]
        .into_iter()
        .find_map(|key| text(reported(response, key)))
}
