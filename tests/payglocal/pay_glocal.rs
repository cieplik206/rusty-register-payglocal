//! A stand-in for PayGlocal's API behind Laravel's HTTP fake. The initiation endpoint checks the
//! request as PayGlocal would (the JWS in `x-gl-token-external` verifies with the merchant's
//! public key and covers the body's digest; the JWE body decrypts with PayGlocal's private key)
//! and answers with a hosted checkout. Each transaction's status URL answers what the test
//! decides. A test also plays PayGlocal signing the `x-gl-token` it posts back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::http::client::{self, HttpFake, Request};
use rusty_register_payglocal::crypto::{self, MerchantKey, PayGlocalKey};
use serde_json::{Value, json};

use crate::keys;

pub const REDIRECT_HOST: &str = "https://checkout.payglocal.test";
pub const STATUS_HOST: &str = "https://api.uat.pygcl.com";

/// How the initiation endpoint answers next.
#[derive(Clone, Debug, PartialEq)]
pub enum Initiation {
    Accept,
    Refuse,
    NoRedirect,
    LoseAnswer,
    ServerError,
}

#[derive(Clone, Debug)]
pub struct Initiated {
    pub gid: String,
    pub merchant_txn_id: String,
    pub payload: Value,
    pub header: Value,
}

#[derive(Default)]
struct State {
    next: Vec<Initiation>,
    initiated: Vec<Initiated>,
    statuses: HashMap<String, Value>,
    unreachable: bool,
    status_calls: usize,
    refused_signatures: usize,
}

#[derive(Clone, Default)]
pub struct PayGlocal {
    state: Arc<Mutex<State>>,
}

impl PayGlocal {
    /// The fake, installed for the test's application; no other request may leave.
    pub fn install() -> (Self, HttpFake) {
        let stand_in = Self::default();
        let initiate = stand_in.clone();
        let status = stand_in.clone();

        let http = client::fake()
            .with("*/gl/v1/payments/initiate/paycollect", move |request: &Request| {
                initiate.initiate(request)
            })
            .with("api.uat.pygcl.com/gl/v1/payments/*", move |request: &Request| {
                status.status(request)
            })
            .prevent_stray_requests();

        (stand_in, http)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next initiations answer so, in order; afterwards they are accepted.
    pub fn answer_next(&self, answers: &[Initiation]) {
        self.state().next.extend_from_slice(answers);
    }

    pub fn initiated(&self) -> Vec<Initiated> {
        self.state().initiated.clone()
    }

    pub fn status_calls(&self) -> usize {
        self.state().status_calls
    }

    pub fn refused_signatures(&self) -> usize {
        self.state().refused_signatures
    }

    /// The status URL answers with an error, as if PayGlocal could not be reached.
    pub fn set_unreachable(&self, unreachable: bool) {
        self.state().unreachable = unreachable;
    }

    /// What the transaction's status URL answers.
    pub fn set_status(&self, gid: &str, body: Value) {
        self.state().statuses.insert(gid.to_owned(), body);
    }

    /// The transaction reported captured, for the amount and currency it was started with, with
    /// `overrides` merged into its `data`.
    pub fn capture(&self, initiated: &Initiated, overrides: Value) {
        self.set_status(&initiated.gid, status_body(initiated, "SENT_FOR_CAPTURE", overrides));
    }

    fn initiate(&self, request: &Request) -> client::FakeHandler {
        let body = String::from_utf8_lossy(request.body()).into_owned();
        let token = request.header("x-gl-token-external").unwrap_or_default().to_owned();

        let merchant_key = PayGlocalKey::from_pem(&keys::merchant().public).expect("the merchant's public key parses");
        let signed = crypto::verify(&token, &merchant_key);
        let (jws_header, _) = crypto::unverified_parts(&token).unwrap_or((Value::Null, Value::Null));
        let digest_matches = signed
            .as_ref()
            .is_ok_and(|claims| claims["digest"] == crypto::digest(&body) && claims["digestAlgorithm"] == "SHA-256");

        if !digest_matches
            || jws_header["x-gl-merchantId"] != "test_merchant"
            || jws_header["kid"] != "test_private_kid"
        {
            self.state().refused_signatures += 1;
            return client::response()
                .status(401)
                .json(json!({ "errors": "signature" }))
                .into();
        }

        let Ok((header, payload)) = crypto::decrypt(&body, &keys::pay_glocal().private) else {
            return client::response()
                .status(400)
                .json(json!({ "errors": "decryption" }))
                .into();
        };

        let answer = {
            let mut state = self.state();
            if state.next.is_empty() {
                Initiation::Accept
            } else {
                state.next.remove(0)
            }
        };

        let number = self.state().initiated.len() + 1;
        let gid = format!(
            "gl_o-test_{number}_{}",
            payload["merchantTxnId"].as_str().unwrap_or_default()
        );
        let initiated = Initiated {
            gid: gid.clone(),
            merchant_txn_id: payload["merchantTxnId"].as_str().unwrap_or_default().to_owned(),
            payload: payload.clone(),
            header,
        };

        match answer {
            Initiation::Refuse => client::response()
                .status(400)
                .json(json!({ "errors": "refused" }))
                .into(),
            Initiation::ServerError => client::response().status(503).json(json!({ "errors": "busy" })).into(),
            Initiation::LoseAnswer => {
                self.state().initiated.push(initiated);
                client::failed_connection()
            }
            Initiation::NoRedirect => {
                self.state().initiated.push(initiated);
                client::response()
                    .json(json!({ "gid": gid, "status": "CREATED", "data": {} }))
                    .into()
            }
            Initiation::Accept => {
                self.state().initiated.push(initiated);
                self.set_status(&gid, status_body_for(&gid, &payload, "INPROGRESS", json!({})));

                client::response()
                    .json(json!({
                        "gid": gid,
                        "status": "CREATED",
                        "message": "Transaction Created Successfully",
                        "data": {
                            "redirectUrl": format!("{REDIRECT_HOST}/pay/{gid}"),
                            "statusUrl": format!("{STATUS_HOST}/gl/v1/payments/{gid}/status?x-gl-token=status-token"),
                            "merchantTxnId": payload["merchantTxnId"],
                        },
                    }))
                    .into()
            }
        }
    }

    fn status(&self, request: &Request) -> client::FakeHandler {
        let mut state = self.state();
        state.status_calls += 1;

        if state.unreachable {
            return client::response().status(503).into();
        }

        let gid = request
            .url()
            .split("/gl/v1/payments/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default()
            .to_owned();

        match state.statuses.get(&gid) {
            Some(body) => client::response().json(body.clone()).into(),
            None => client::response()
                .status(404)
                .json(json!({ "errors": "not found" }))
                .into(),
        }
    }
}

/// The body PayGlocal's status API answers with, in the shape it sends.
pub fn status_body(initiated: &Initiated, status: &str, overrides: Value) -> Value {
    status_body_for(&initiated.gid, &initiated.payload, status, overrides)
}

fn status_body_for(gid: &str, payload: &Value, status: &str, overrides: Value) -> Value {
    let mut data = json!({
        "gid": gid,
        "payment-method": "CARD",
        "Amount": payload["paymentData"]["totalAmount"],
        "txnCurrency": payload["paymentData"]["txnCurrency"],
        "merchantTxnId": payload["merchantTxnId"],
        "status": status,
    });
    if let (Some(data), Some(overrides)) = (data.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            data.insert(key.clone(), value.clone());
        }
    }

    json!({
        "gid": gid,
        "status": status,
        "message": format!("Transaction is {}", status.to_lowercase()),
        "reasonCode": "GL-201-001",
        "data": data,
        "errors": null,
    })
}

/// The claims PayGlocal signs into the `x-gl-token` it posts back for a transaction.
pub fn claims(initiated: &Initiated) -> Value {
    json!({
        "gid": initiated.gid,
        "merchantTxnId": initiated.merchant_txn_id,
        "status": "SENT_FOR_CAPTURE",
        "Amount": initiated.payload["paymentData"]["totalAmount"],
        "statusUrl": format!("{STATUS_HOST}/gl/v1/payments/{}/status?x-gl-token=status-token", initiated.gid),
        "x-gl-merchantId": "test_merchant",
    })
}

/// The `x-gl-token` PayGlocal posts, signed with PayGlocal's private key.
pub fn token(claims: &Value) -> String {
    sign_with(&keys::pay_glocal().private, claims)
}

/// A token signed with a key PayGlocal does not hold.
pub fn forged_token(claims: &Value) -> String {
    sign_with(&keys::stranger().private, claims)
}

fn sign_with(private_pem: &str, claims: &Value) -> String {
    let key = MerchantKey::from_pem(private_pem).expect("the private key parses");

    crypto::sign_compact(&json!({ "kid": "test_public_kid" }), claims, &key).expect("the token is signed")
}
