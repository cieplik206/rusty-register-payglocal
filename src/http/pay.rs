//! `GET /payglocal/pay/{reference}`: where checkout sends the shopper. Starts the hosted checkout
//! on PayGlocal, or resumes the one started for the payment, and sends the shopper there.

use laravel::prelude::*;

use super::{payment_of, to_success};
use crate::payments::{Start, start};

pub async fn show(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(&reference).await?;

    match start(&payment).await? {
        Start::Redirect(url) => Ok(Redirect::to(url).status(303).into_response()),
        Start::Paid => to_success(&session, payment.order_key()),
        Start::Waiting => super::returns::page(&payment, "waiting", None).await,
        Start::Failed => super::returns::page(&payment, "failed", None).await,
        Start::Unavailable => super::returns::page(&payment, "unavailable", None).await,
    }
}
