//! The plugin's records: the PayGlocal payment of an order, each hosted checkout PayGlocal was
//! asked to start for it, and the callbacks and webhooks PayGlocal sent.
//!
//! Three states stay apart: the order's status belongs to the core (`pending_payment`, then
//! `processing`), the payment's state says whether the order is paid, and each attempt keeps the
//! status PayGlocal last reported for its own transaction.

use laravel::model::model;
use laravel::time::Timestamp;

use crate::status::PayGlocalPaymentStatus;

/// The payment of one order through PayGlocal.
#[model(table = "payglocal_payments")]
pub struct PayGlocalPayment {
    pub id: i64,
    pub order_id: i32,
    /// The unguessable reference in the shopper's payment links.
    pub reference: String,
    /// The amount PayGlocal is asked for, as sent: the order's base grand total with the
    /// currency's decimals (`103.50`).
    pub amount: String,
    /// The store (base) currency the order is charged in.
    pub currency: String,
    #[default]
    pub state: String,
    pub current_attempt_id: Option<i64>,
    pub paid_attempt_id: Option<i64>,
    pub paid_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PayGlocalPayment {
    pub const AWAITING: &str = "awaiting";
    pub const PAID: &str = "paid";

    pub fn is_paid(&self) -> bool {
        self.state == Self::PAID
    }

    /// The order id as the core's models take it.
    pub fn order_key(&self) -> u32 {
        u32::try_from(self.order_id).unwrap_or_default()
    }
}

/// One hosted checkout PayGlocal was asked to start for the payment, under its own
/// `merchantTxnId`.
#[model(table = "payglocal_attempts")]
pub struct PayGlocalAttempt {
    pub id: i64,
    pub payment_id: i64,
    pub order_id: i32,
    pub number: i32,
    pub merchant_txn_id: String,
    /// PayGlocal's transaction id, from the initiation's answer.
    pub gid: Option<String>,
    pub status: String,
    pub redirect_url: Option<String>,
    /// The status URL PayGlocal gave with the initiation: the only one the plugin asks.
    pub status_url: Option<String>,
    pub status_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// The state of an attempt: the plugin's own while the initiation is out, PayGlocal's afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptState {
    /// The initiation is being sent.
    Sending,
    /// The initiation went out and no usable answer came back. The shopper never saw where to pay,
    /// so the next try starts a new attempt.
    Uncertain,
    /// PayGlocal refused the initiation, or gave nowhere to send the shopper.
    Failed,
    /// PayGlocal started the hosted checkout; the shopper is sent to its redirect URL.
    Initiated,
    /// What PayGlocal reported about the transaction since.
    Reported(PayGlocalPaymentStatus),
}

impl AttemptState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sending => "sending",
            Self::Uncertain => "uncertain",
            Self::Failed => "failed",
            Self::Initiated => "initiated",
            Self::Reported(status) => status.value(),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "sending" => Self::Sending,
            "uncertain" => Self::Uncertain,
            "failed" => Self::Failed,
            "initiated" => Self::Initiated,
            other => Self::Reported(PayGlocalPaymentStatus::parse(other)?),
        })
    }

    /// Every value the `status` column takes.
    pub fn all_values() -> Vec<&'static str> {
        let mut values = vec!["sending", "uncertain", "failed", "initiated"];
        values.extend(PayGlocalPaymentStatus::ALL.iter().map(|status| status.value()));
        values
    }

    /// The shopper may still pay through the attempt's hosted checkout.
    pub fn is_payable(self) -> bool {
        matches!(
            self,
            Self::Initiated | Self::Reported(PayGlocalPaymentStatus::InProgress)
        )
    }

    /// No later answer can make the attempt paid.
    pub fn is_dead(self) -> bool {
        match self {
            Self::Uncertain | Self::Failed => true,
            Self::Reported(status) => status.is_final() && !status.is_successful(),
            Self::Sending | Self::Initiated => false,
        }
    }
}

impl PayGlocalAttempt {
    pub fn state(&self) -> AttemptState {
        AttemptState::parse(&self.status).unwrap_or(AttemptState::Uncertain)
    }
}

/// A callback, webhook or status check, and what the plugin did with it.
#[model(table = "payglocal_events")]
pub struct PayGlocalEvent {
    pub id: i64,
    pub kind: String,
    pub attempt_id: Option<i64>,
    pub order_id: Option<i32>,
    pub merchant_txn_id: Option<String>,
    pub gid: Option<String>,
    pub status: Option<String>,
    pub outcome: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
