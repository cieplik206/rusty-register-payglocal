//! The life of an order's PayGlocal payment: opened when checkout places the order, started on
//! PayGlocal as one hosted checkout or more (attempts), and settled once, whichever of the
//! callback, the webhook or the shopper's return first learns from PayGlocal's status API that an
//! attempt was captured.
//!
//! Nothing is settled on the word of a browser or a token alone: a signed token only says which
//! attempt to ask about, and the status URL PayGlocal gave when the attempt was started is asked.
//! The answer must report the payment captured for this merchant, this attempt, the amount and
//! the currency the order was charged; only then is the order invoiced and marked paid.
//!
//! Every write that decides an outcome runs under a lock of the payment row, taken before the
//! lock of an attempt or of the order, so concurrent callbacks, webhooks and returns line up.
//! No request leaves for PayGlocal while a lock is held.

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use rusty_register::models::core::Currency;
use rusty_register::models::sales::{
    Invoice, Order, OrderAddress, OrderComment, OrderItem, OrderPayment, OrderTransaction,
};
use rusty_register::sales::invoices::{self, NewInvoice, NewInvoiceItems};
use serde_json::{Map, Value, json};

use crate::client::{self, InitiateError, PayGlocal};
use crate::config::PayGlocalConfig;
use crate::models::{AttemptState, PayGlocalAttempt, PayGlocalPayment};
use crate::status::PayGlocalPaymentStatus;
use crate::{CODE, lang, money};

/// How long the shopper is sent back to the hosted checkout an attempt started, before a new one
/// is started for them.
pub const REUSE_FOR_SECONDS: i64 = 10 * 60;

/// How long an initiation counts as still being sent by another request.
pub const SENDING_FOR_SECONDS: i64 = 60;

/// The order's PayGlocal payment, opened in the transaction that places the order: the amount
/// and currency PayGlocal will be asked for, and the order awaiting it. Returns the local page
/// the shopper pays from; nothing is sent to PayGlocal here. Called again for the same order, it
/// returns the same page.
pub async fn open(order: &Order) -> laravel::Result<String> {
    let existing = PayGlocalPayment::query()
        .filter(PayGlocalPayment::order_id.eq(order_key(order.id)?))
        .first()
        .await?;

    let payment = match existing {
        Some(payment) => payment,
        None => {
            let config = PayGlocalConfig::for_order(order).await?;
            let currency = order
                .base_currency_code
                .as_deref()
                .map(|code| code.trim().to_ascii_uppercase())
                .unwrap_or_default();

            if !config.accepts(&currency) {
                return Err(laravel::Error::msg(format!(
                    "PayGlocal does not take payments in {currency:?}."
                )));
            }

            let decimals = currency_decimals(&currency).await?;
            let amount = order
                .base_grand_total
                .as_ref()
                .and_then(|total| money::format(total, decimals))
                .filter(|amount| amount.bytes().any(|digit| (b'1'..=b'9').contains(&digit)))
                .ok_or_else(|| laravel::Error::msg("The order has no amount to pay."))?;

            let payment = create!(PayGlocalPayment {
                order_id: order_key(order.id)?,
                reference: laravel::str::uuid().simple().to_string(),
                amount: amount.clone(),
                currency: currency.clone(),
                state: PayGlocalPayment::AWAITING.to_owned(),
                current_attempt_id: None,
                paid_attempt_id: None,
                paid_at: None,
            })
            .await?;

            update!(Order::query().filter(Order::id.eq(order.id)) {
                status: Order::STATUS_PENDING_PAYMENT.to_owned(),
            })
            .await?;

            tracing::info!(order_id = order.id, payment = payment.id, %amount, %currency, "payglocal: payment opened");

            payment
        }
    };

    route!(crate::http::pay::show, payment.reference.as_str())
}

/// Where a start leaves the shopper.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// On to PayGlocal's hosted checkout.
    Redirect(String),
    /// The order is paid.
    Paid,
    /// Another request is starting the hosted checkout right now.
    Waiting,
    /// PayGlocal refused, or its answer was lost; the shopper may try again.
    Failed,
    /// PayGlocal is switched off or its credentials cannot be used.
    Unavailable,
}

/// Sends the shopper to the hosted checkout of the payment's live attempt, or starts a new one.
/// Repeated and concurrent requests share one attempt: only the request that claimed it asks
/// PayGlocal, outside any transaction, and its answer is recorded under the payment's lock.
pub async fn start(payment: &PayGlocalPayment) -> laravel::Result<Start> {
    if payment.is_paid() {
        return Ok(Start::Paid);
    }

    let config = config_of(payment).await?;

    if !config.is_enabled() {
        return Ok(Start::Unavailable);
    }

    let credentials = match config.credentials() {
        Ok(credentials) => credentials,
        Err(error) => {
            tracing::error!(payment = payment.id, %error, "payglocal: credentials unusable");
            return Ok(Start::Unavailable);
        }
    };

    // An attempt the shopper may still be paying through is asked about before it is replaced,
    // so a capture that happened meanwhile settles the order instead of a second checkout.
    for attempt in payable_attempts(payment.id).await? {
        if !is_recent(&attempt, REUSE_FOR_SECONDS) {
            match confirm(&config, &attempt, None, "start").await {
                Ok(_) => {}
                Err(error) => tracing::warn!(attempt = attempt.id, %error, "payglocal: status unavailable"),
            }
        }
    }

    let attempt = match claim(payment.id).await? {
        Claim::Paid => return Ok(Start::Paid),
        Claim::Waiting => return Ok(Start::Waiting),
        Claim::Redirect(url) => return Ok(Start::Redirect(url)),
        Claim::Send(attempt) => *attempt,
    };

    let order = Order::find_or_fail(payment.order_key()).await?;
    let payload = json!({
        "merchantTxnId": attempt.merchant_txn_id,
        "paymentData": {
            "totalAmount": payment.amount,
            "txnCurrency": payment.currency,
            "billingData": billing_data(&order).await?,
        },
        "merchantCallbackURL": route!(crate::http::callback::store, payment.reference.as_str())?,
    });

    tracing::info!(
        order_id = order.id,
        attempt = attempt.id,
        merchant_txn_id = %attempt.merchant_txn_id,
        "payglocal: initiating the hosted checkout"
    );

    let answer = PayGlocal::new(&config, credentials).initiate(&payload).await;

    record_initiation(payment.id, attempt.id, answer).await
}

enum Claim {
    Paid,
    Waiting,
    Redirect(String),
    Send(Box<PayGlocalAttempt>),
}

/// Under the payment's lock: the live attempt's checkout, the wait for one being sent, or a new
/// attempt this request sends.
async fn claim(payment_id: i64) -> laravel::Result<Claim> {
    db::transaction(async |_| {
        let mut payment = lock_payment(payment_id).await?;

        if payment.is_paid() {
            return Ok(Claim::Paid);
        }

        let current = match payment.current_attempt_id {
            Some(id) => PayGlocalAttempt::find(id).await?,
            None => None,
        };

        if let Some(attempt) = &current {
            match attempt.state() {
                AttemptState::Sending if is_recent(attempt, SENDING_FOR_SECONDS) => return Ok(Claim::Waiting),
                state if state.is_payable() && is_recent(attempt, REUSE_FOR_SECONDS) => {
                    if let Some(url) = &attempt.redirect_url {
                        return Ok(Claim::Redirect(url.clone()));
                    }
                }
                AttemptState::Reported(PayGlocalPaymentStatus::SentForCapture) => return Ok(Claim::Waiting),
                _ => {}
            }
        }

        let number = PayGlocalAttempt::query()
            .filter(PayGlocalAttempt::payment_id.eq(payment.id))
            .order_by(PayGlocalAttempt::number.desc())
            .first()
            .await?
            .map_or(1, |latest| latest.number + 1);

        let attempt = create!(PayGlocalAttempt {
            payment_id: payment.id,
            order_id: payment.order_id,
            number,
            merchant_txn_id: merchant_txn_id(payment.order_id),
            gid: None,
            status: AttemptState::Sending.as_str().to_owned(),
            redirect_url: None,
            status_url: None,
            status_at: None,
        })
        .await?;

        update!(payment {
            current_attempt_id: Some(attempt.id)
        })
        .await?;

        Ok(Claim::Send(Box::new(attempt)))
    })
    .await
}

/// Records PayGlocal's answer to the attempt's initiation, unless something settled it since.
async fn record_initiation(
    payment_id: i64,
    attempt_id: i64,
    answer: Result<client::Initiated, InitiateError>,
) -> laravel::Result<Start> {
    db::transaction(async |_| {
        let payment = lock_payment(payment_id).await?;
        let mut attempt = lock_attempt(attempt_id).await?;

        if payment.is_paid() {
            return Ok(Start::Paid);
        }

        if attempt.state() != AttemptState::Sending {
            return Ok(match (attempt.state().is_payable(), &attempt.redirect_url) {
                (true, Some(url)) => Start::Redirect(url.clone()),
                _ => Start::Failed,
            });
        }

        match answer {
            Ok(initiated) => {
                let gid_taken = match &initiated.gid {
                    Some(gid) => {
                        PayGlocalAttempt::query()
                            .filter(PayGlocalAttempt::gid.eq(gid.as_str()))
                            .exists()
                            .await?
                    }
                    None => false,
                };

                if gid_taken {
                    tracing::error!(
                        attempt = attempt.id,
                        "payglocal: the initiation answered with another attempt's gid"
                    );
                    update!(attempt {
                        status: AttemptState::Failed.as_str().to_owned()
                    })
                    .await?;
                    return Ok(Start::Failed);
                }

                tracing::info!(
                    order_id = attempt.order_id,
                    attempt = attempt.id,
                    gid = initiated.gid.as_deref().unwrap_or_default(),
                    "payglocal: hosted checkout started"
                );

                let url = initiated.redirect_url.clone();
                update!(attempt {
                    status: AttemptState::Initiated.as_str().to_owned(),
                    gid: initiated.gid,
                    redirect_url: Some(initiated.redirect_url),
                    status_url: initiated.status_url,
                    status_at: Some(laravel::now()),
                })
                .await?;

                Ok(Start::Redirect(url))
            }
            Err(error) => {
                let state = match error {
                    InitiateError::Refused(_) => AttemptState::Failed,
                    InitiateError::Uncertain(_) | InitiateError::Crypto(_) => AttemptState::Uncertain,
                };

                tracing::warn!(attempt = attempt.id, %error, "payglocal: initiation not accepted");

                update!(attempt {
                    status: state.as_str().to_owned()
                })
                .await?;

                Ok(Start::Failed)
            }
        }
    })
    .await
}

/// What asking PayGlocal about an attempt came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// The capture was verified and the order is paid by it now.
    Settled { order_id: u32 },
    /// The order was already paid, by this attempt or another one.
    AlreadyPaid { order_id: u32 },
    /// PayGlocal does not report the attempt captured (yet).
    NotCaptured(Option<PayGlocalPaymentStatus>),
    /// PayGlocal reports a capture that does not match the order; nothing was settled.
    Mismatch(String),
    /// There is nothing to ask: the attempt has no status URL.
    Unknown,
}

impl Confirmation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Settled { .. } => "settled",
            Self::AlreadyPaid { .. } => "already_paid",
            Self::NotCaptured(_) => "not_captured",
            Self::Mismatch(_) => "mismatch",
            Self::Unknown => "unknown",
        }
    }
}

/// Asks PayGlocal's status URL about the attempt and settles the order when the answer verifies.
/// `claims` are those of a token PayGlocal signed about the attempt, checked against it too.
/// Fails only when the status cannot be read, so a webhook is retried.
pub async fn confirm(
    config: &PayGlocalConfig,
    attempt: &PayGlocalAttempt,
    claims: Option<&Value>,
    kind: &str,
) -> laravel::Result<Confirmation> {
    let payment = PayGlocalPayment::find_or_fail(attempt.payment_id).await?;

    if let Some(claims) = claims
        && let Some(reason) = token_mismatch(config, attempt, claims)
    {
        tracing::warn!(attempt = attempt.id, kind, %reason, "payglocal: a token about another payment was ignored");
        return Ok(Confirmation::Mismatch(reason));
    }

    if payment.paid_attempt_id == Some(attempt.id) {
        return Ok(Confirmation::AlreadyPaid {
            order_id: payment.order_key(),
        });
    }

    let Some(status_url) = attempt.status_url.clone() else {
        return Ok(Confirmation::Unknown);
    };

    let response = client::status(config, &status_url)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    let status = client::text(response.get("status"))
        .or_else(|| client::text(client::reported(&response, "status")))
        .and_then(|status| PayGlocalPaymentStatus::parse(&status));

    if !status.is_some_and(PayGlocalPaymentStatus::is_successful) {
        if let Some(status) = status {
            record_status(attempt.id, status).await?;
        }
        return Ok(Confirmation::NotCaptured(status));
    }

    let decimals = currency_decimals(&payment.currency).await?;
    if let Some(reason) = capture_mismatch(config, attempt, &payment, &response, decimals) {
        tracing::error!(order_id = payment.order_id, attempt = attempt.id, kind, %reason, "payglocal: a capture that does not match the order was not settled");

        let order = Order::find_or_fail(payment.order_key()).await?;
        add_comment(
            &order,
            &lang::get_with(
                "app.comment.mismatch",
                &[
                    ("gid", attempt.gid.as_deref().unwrap_or(&attempt.merchant_txn_id)),
                    ("reason", &reason),
                ],
            ),
        )
        .await?;

        return Ok(Confirmation::Mismatch(reason));
    }

    settle(payment.id, attempt.id, &response).await
}

/// Why a signed token cannot be about the attempt.
fn token_mismatch(config: &PayGlocalConfig, attempt: &PayGlocalAttempt, claims: &Value) -> Option<String> {
    if client::text(claims.get("merchantTxnId")).as_deref() != Some(attempt.merchant_txn_id.as_str()) {
        return Some("the token names another merchant transaction".to_owned());
    }

    if let (Some(claimed), Some(gid)) = (client::text(claims.get("gid")), &attempt.gid)
        && &claimed != gid
    {
        return Some("the token names another PayGlocal transaction".to_owned());
    }

    if let Some(merchant) = client::reported_merchant(claims)
        && Some(merchant.as_str()) != config.merchant_id.as_deref().map(str::trim)
    {
        return Some("the token was issued for another merchant account".to_owned());
    }

    None
}

/// Why a captured status does not pay the attempt's order: another merchant, transaction, amount
/// or currency.
fn capture_mismatch(
    config: &PayGlocalConfig,
    attempt: &PayGlocalAttempt,
    payment: &PayGlocalPayment,
    response: &Value,
    decimals: u32,
) -> Option<String> {
    if let Some(merchant) = client::reported_merchant(response)
        && Some(merchant.as_str()) != config.merchant_id.as_deref().map(str::trim)
    {
        return Some("it was captured for another merchant account".to_owned());
    }

    match client::text(client::reported(response, "merchantTxnId")) {
        Some(reported) if reported != attempt.merchant_txn_id => {
            return Some(format!("it names merchant transaction {reported}"));
        }
        _ => {}
    }

    if let (Some(reported), Some(gid)) = (client::text(client::reported(response, "gid")), &attempt.gid)
        && &reported != gid
    {
        return Some(format!("it names PayGlocal transaction {reported}"));
    }

    match client::captured_currency(response) {
        Some(currency) if currency == payment.currency => {}
        Some(currency) => return Some(format!("it was charged in {currency} instead of {}", payment.currency)),
        None => return Some("it reports no currency".to_owned()),
    }

    match client::captured_amount(response).and_then(|amount| money::reported(amount, decimals)) {
        Some(amount) if amount == payment.amount => None,
        Some(amount) => Some(format!(
            "it captured {amount} {} instead of {} {}",
            payment.currency, payment.amount, payment.currency
        )),
        None => Some("it reports no amount".to_owned()),
    }
}

/// Moves the attempt to a status PayGlocal reported, unless it is captured already.
async fn record_status(attempt_id: i64, status: PayGlocalPaymentStatus) -> laravel::Result<()> {
    let Some(attempt) = PayGlocalAttempt::find(attempt_id).await? else {
        return Ok(());
    };

    db::transaction(async |_| {
        lock_payment(attempt.payment_id).await?;
        let mut attempt = lock_attempt(attempt_id).await?;

        let moves = match attempt.state() {
            AttemptState::Reported(PayGlocalPaymentStatus::SentForCapture) => false,
            AttemptState::Reported(current) => current != status && !current.is_final(),
            _ => true,
        };

        if moves {
            update!(attempt {
                status: AttemptState::Reported(status).as_str().to_owned(),
                status_at: Some(laravel::now()),
            })
            .await?;
        }

        Ok(())
    })
    .await
}

/// Marks the order paid by the verified capture, once: the attempt captured, the invoice of what
/// is left to invoice, the transaction of PayGlocal's payment, the order on to processing and its
/// payment's details. A second captured attempt of a paid order is left for a refund.
async fn settle(payment_id: i64, attempt_id: i64, response: &Value) -> laravel::Result<Confirmation> {
    db::transaction(async |_| {
        let mut payment = lock_payment(payment_id).await?;
        let mut attempt = lock_attempt(attempt_id).await?;
        let order = Order::query()
            .filter(Order::id.eq(payment.order_key()))
            .lock_for_update()
            .first()
            .await?
            .ok_or_else(|| laravel::Error::msg("The order of the PayGlocal payment is gone."))?;
        let gid = attempt.gid.clone().unwrap_or_else(|| attempt.merchant_txn_id.clone());
        let captured = PayGlocalPaymentStatus::SentForCapture.value();

        if attempt.status != captured {
            update!(attempt {
                status: captured.to_owned(),
                status_at: Some(laravel::now()),
            })
            .await?;
        }

        if payment.is_paid() {
            if payment.paid_attempt_id != Some(attempt.id) {
                tracing::error!(
                    order_id = order.id,
                    attempt = attempt.id,
                    "payglocal: a second payment of a paid order was captured"
                );
                add_comment(&order, &lang::get_with("app.comment.second-payment", &[("gid", &gid)])).await?;
            }

            return Ok(Confirmation::AlreadyPaid { order_id: order.id });
        }

        update!(payment {
            state: PayGlocalPayment::PAID.to_owned(),
            paid_attempt_id: Some(attempt.id),
            paid_at: Some(laravel::now()),
        })
        .await?;

        if order.status.as_deref() == Some(Order::STATUS_CANCELED) {
            tracing::error!(
                order_id = order.id,
                attempt = attempt.id,
                "payglocal: a canceled order was paid"
            );
            add_comment(&order, &lang::get_with("app.comment.canceled-paid", &[("gid", &gid)])).await?;
            return Ok(Confirmation::Settled { order_id: order.id });
        }

        let invoice = if order.can_invoice().await? {
            Some(invoice(&order).await?)
        } else {
            Invoice::query()
                .filter(Invoice::order_id.eq(order.id))
                .order_by(Invoice::id.desc())
                .first()
                .await?
        };

        create!(OrderTransaction {
            transaction_id: gid.clone(),
            status: Some(captured.to_owned()),
            r#type: Some(CODE.to_owned()),
            amount: order.base_grand_total.clone(),
            payment_method: Some(CODE.to_owned()),
            data: Some(response.clone()),
            invoice_id: invoice.map_or(0, |invoice| invoice.id),
            order_id: order.id,
        })
        .await?;

        if let Some(mut order_payment) = OrderPayment::query()
            .filter(OrderPayment::order_id.eq(order.id))
            .first()
            .await?
        {
            let mut additional = match order_payment.additional.clone() {
                Some(Value::Object(additional)) => additional,
                _ => Map::new(),
            };
            additional.insert("payglocal_gid".to_owned(), json!(attempt.gid));
            additional.insert("payglocal_merchant_txn_id".to_owned(), json!(attempt.merchant_txn_id));
            additional.insert("payglocal_status".to_owned(), json!(captured));

            update!(order_payment {
                additional: Some(Value::Object(additional))
            })
            .await?;
        }

        let order = Order::find_or_fail(order.id).await?;

        if matches!(
            order.status.as_deref(),
            Some(Order::STATUS_PENDING | Order::STATUS_PENDING_PAYMENT)
        ) {
            update!(Order::query().filter(Order::id.eq(order.id)) {
                status: Order::STATUS_PROCESSING.to_owned(),
            })
            .await?;
        }

        add_comment(&order, &lang::get_with("app.comment.paid", &[("gid", &gid)])).await?;

        tracing::info!(
            order_id = order.id,
            attempt = attempt.id,
            gid = %gid,
            amount = %payment.amount,
            currency = %payment.currency,
            "payglocal: order paid"
        );

        Ok(Confirmation::Settled { order_id: order.id })
    })
    .await
}

/// Asks PayGlocal about every attempt the shopper may have paid through, as they come back.
/// Returns the payment as it stands afterwards.
pub async fn refresh(payment: &PayGlocalPayment, kind: &str) -> laravel::Result<PayGlocalPayment> {
    if payment.is_paid() {
        return Ok(payment.clone());
    }

    let config = config_of(payment).await?;

    for attempt in payable_attempts(payment.id).await? {
        if let Err(error) = confirm(&config, &attempt, None, kind).await {
            tracing::warn!(attempt = attempt.id, %error, "payglocal: status unavailable");
        }
    }

    PayGlocalPayment::find_or_fail(payment.id).await
}

/// The settings of the channel the payment's order was placed in.
pub async fn config_of(payment: &PayGlocalPayment) -> laravel::Result<PayGlocalConfig> {
    match Order::query().filter(Order::id.eq(payment.order_key())).first().await? {
        Some(order) => PayGlocalConfig::for_order(&order).await,
        None => PayGlocalConfig::load().await,
    }
}

/// The payment's attempts that PayGlocal may still capture, newest first.
pub async fn payable_attempts(payment_id: i64) -> laravel::Result<Vec<PayGlocalAttempt>> {
    Ok(PayGlocalAttempt::query()
        .filter(PayGlocalAttempt::payment_id.eq(payment_id))
        .order_by(PayGlocalAttempt::number.desc())
        .get()
        .await?
        .into_iter()
        .filter(|attempt| attempt.state().is_payable() && attempt.status_url.is_some())
        .collect())
}

/// The attempt a `merchantTxnId` names.
pub async fn attempt_of(merchant_txn_id: &str) -> laravel::Result<Option<PayGlocalAttempt>> {
    PayGlocalAttempt::query()
        .filter(PayGlocalAttempt::merchant_txn_id.eq(merchant_txn_id))
        .first()
        .await
}

/// `PGLO{order id}T` and ten random upper case characters: unique, and never read as the cart
/// id the original package put after `PGL`.
pub fn merchant_txn_id(order_id: i32) -> String {
    format!("PGLO{order_id}T{}", laravel::str::random(10).to_uppercase())
}

/// The cart id of a `merchantTxnId` of the original package (`PGL{cart id}T…`).
pub fn legacy_cart_id(merchant_txn_id: &str) -> Option<u32> {
    let digits = merchant_txn_id.strip_prefix("PGL")?;
    let end = digits.find(|character: char| !character.is_ascii_digit())?;

    if end == 0 || !digits[end..].starts_with('T') {
        return None;
    }

    digits[..end].parse().ok().filter(|id| *id != 0)
}

/// `prepareBillingData`: the order's billing address's filled fields, the customer's email
/// standing in for the address's.
async fn billing_data(order: &Order) -> laravel::Result<Value> {
    let Some(address) = OrderAddress::query()
        .filter(OrderAddress::order_id.eq(order.id))
        .filter(OrderAddress::address_type.eq(OrderAddress::ADDRESS_TYPE_BILLING))
        .first()
        .await?
    else {
        return Ok(json!([]));
    };

    let fields = [
        ("firstName", Some(address.first_name)),
        ("lastName", Some(address.last_name)),
        ("emailId", address.email.or_else(|| order.customer_email.clone())),
        ("phoneNumber", address.phone),
        ("addressStreet1", Some(address.address)),
        ("addressCity", Some(address.city)),
        ("addressState", address.state),
        ("addressPostalCode", address.postcode),
        ("addressCountry", address.country),
    ];

    let billing: Map<String, Value> = fields
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(key, value)| (key, Value::String(value)))
        .collect();

    Ok(if billing.is_empty() {
        json!([])
    } else {
        Value::Object(billing)
    })
}

/// The decimals of the currency, from the store's currencies; two when the store has none.
pub async fn currency_decimals(code: &str) -> laravel::Result<u32> {
    Ok(Currency::query()
        .filter(Currency::code.eq(code.to_ascii_uppercase()))
        .first()
        .await?
        .map_or(2, |currency| currency.decimal))
}

/// Every item's quantity still to invoice, invoiced.
async fn invoice(order: &Order) -> laravel::Result<Invoice> {
    let items: Vec<OrderItem> = order.items().get().await?;

    invoices::create(
        NewInvoice {
            order_id: order.id,
            invoice: NewInvoiceItems {
                items: items.iter().map(|item| (item.id, item.qty_to_invoice())).collect(),
            },
        },
        None,
        None,
    )
    .await
}

/// The comment, once.
async fn add_comment(order: &Order, comment: &str) -> laravel::Result<()> {
    let exists = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .filter(OrderComment::comment.eq(comment))
        .exists()
        .await?;

    if !exists {
        create!(OrderComment {
            order_id: Some(order.id),
            comment: comment.to_owned(),
            customer_notified: false,
        })
        .await?;
    }

    Ok(())
}

fn is_recent(attempt: &PayGlocalAttempt, seconds: i64) -> bool {
    let at = attempt.status_at.or(attempt.updated_at).or(attempt.created_at);

    at.is_some_and(|at| laravel::now().timestamp().as_second() - at.as_second() < seconds)
}

async fn lock_payment(id: i64) -> laravel::Result<PayGlocalPayment> {
    PayGlocalPayment::query()
        .filter(PayGlocalPayment::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The PayGlocal payment is gone."))
}

async fn lock_attempt(id: i64) -> laravel::Result<PayGlocalAttempt> {
    PayGlocalAttempt::query()
        .filter(PayGlocalAttempt::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The PayGlocal attempt is gone."))
}

fn order_key(id: u32) -> laravel::Result<i32> {
    i32::try_from(id).map_err(|_| laravel::Error::msg("The order id is out of range."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merchant_transaction_ids_are_never_read_as_legacy_cart_ids() {
        let id = merchant_txn_id(42);
        assert!(id.starts_with("PGLO42T"));
        assert_eq!(id.len(), "PGLO42T".len() + 10);
        assert_eq!(legacy_cart_id(&id), None);
    }

    #[test]
    fn reads_the_cart_of_a_legacy_merchant_transaction_id() {
        assert_eq!(legacy_cart_id("PGL15TABCDEFGHIJ"), Some(15));
        assert_eq!(legacy_cart_id("PGL0TABC"), None);
        assert_eq!(legacy_cart_id("PGLTABC"), None);
        assert_eq!(legacy_cart_id("PGL15XABC"), None);
        assert_eq!(legacy_cart_id("XYZ15TABC"), None);
    }
}
