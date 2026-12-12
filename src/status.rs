//! Port of `Webkul\PayGlocal\Enums\PayGlocalPaymentStatus`: the transaction statuses PayGlocal
//! reports.

/// A status as PayGlocal's status API and tokens spell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayGlocalPaymentStatus {
    InProgress,
    SentForCapture,
    Abandoned,
    IssuerDecline,
    CustomerCancelled,
    AuthenticationTimeout,
    GeneralDecline,
    RequestError,
    SystemError,
}

impl PayGlocalPaymentStatus {
    pub const ALL: [Self; 9] = [
        Self::InProgress,
        Self::SentForCapture,
        Self::Abandoned,
        Self::IssuerDecline,
        Self::CustomerCancelled,
        Self::AuthenticationTimeout,
        Self::GeneralDecline,
        Self::RequestError,
        Self::SystemError,
    ];

    /// The status as PayGlocal spells it.
    pub fn value(self) -> &'static str {
        match self {
            Self::InProgress => "INPROGRESS",
            Self::SentForCapture => "SENT_FOR_CAPTURE",
            Self::Abandoned => "ABANDONED",
            Self::IssuerDecline => "ISSUER_DECLINE",
            Self::CustomerCancelled => "CUSTOMER_CANCELLED",
            Self::AuthenticationTimeout => "AUTHENTICATION_TIMEOUT",
            Self::GeneralDecline => "GENERAL_DECLINE",
            Self::RequestError => "REQUEST_ERROR",
            Self::SystemError => "SYSTEM_ERROR",
        }
    }

    /// The status a value names, regardless of case and surrounding space.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_uppercase();

        Self::ALL.into_iter().find(|status| status.value() == value)
    }

    /// The payment was captured, which only `SENT_FOR_CAPTURE` means.
    pub fn is_successful(self) -> bool {
        self == Self::SentForCapture
    }

    /// No later status follows: captured, or ended unpaid.
    pub fn is_final(self) -> bool {
        self != Self::InProgress
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sent_for_capture_is_a_payment() {
        for status in PayGlocalPaymentStatus::ALL {
            assert_eq!(status.is_successful(), status == PayGlocalPaymentStatus::SentForCapture);
            assert_eq!(PayGlocalPaymentStatus::parse(status.value()), Some(status));
        }

        assert_eq!(
            PayGlocalPaymentStatus::parse(" sent_for_capture "),
            Some(PayGlocalPaymentStatus::SentForCapture)
        );
        assert_eq!(PayGlocalPaymentStatus::parse("CAPTURED"), None);
        assert!(!PayGlocalPaymentStatus::InProgress.is_final());
    }
}
