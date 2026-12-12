//! The storefront the tests shop in: the core and this plugin (with, where a test needs another
//! payment method, the tests' own [`crate::other_method`]), a simple product created through the
//! admin catalog, and a guest who checks out through the storefront's API.

use std::sync::Mutex;

use laravel::Application;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::http::auth;
use rusty_register::models::product::Product;
use rusty_register::models::sales::{Invoice, Order, OrderTransaction};
use rusty_register::models::user::Admin;
use rusty_register::support::routes;
use rusty_register_payglocal::PayGlocalServiceProvider;
use rusty_register_payglocal::models::{PayGlocalAttempt, PayGlocalEvent, PayGlocalPayment};
use serde_json::{Value, json};

use crate::keys;
use crate::other_method::OtherMethodServiceProvider;

/// The settings of a storefront paying through the simulated PayGlocal, with `envs` over them.
pub fn payglocal_envs(envs: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = vec![
        ("PAYGLOCAL_ENABLED".into(), "true".into()),
        ("PAYGLOCAL_SANDBOX".into(), "true".into()),
        ("PAYGLOCAL_MERCHANT_ID".into(), "test_merchant".into()),
        ("PAYGLOCAL_PUBLIC_KEY_ID".into(), "test_public_kid".into()),
        ("PAYGLOCAL_PRIVATE_KEY_ID".into(), "test_private_kid".into()),
        ("PAYGLOCAL_PUBLIC_KEY".into(), keys::pay_glocal().public.clone()),
        (
            "PAYGLOCAL_MERCHANT_PRIVATE_KEY".into(),
            keys::merchant().private.clone(),
        ),
        ("PAYGLOCAL_ACCEPTED_CURRENCIES".into(), "usd, INR".into()),
    ];

    for (name, value) in envs {
        all.retain(|(existing, _)| existing != name);
        all.push(((*name).into(), (*value).into()));
    }

    all
}

pub fn storefront(envs: &[(&str, &str)]) -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PayGlocalServiceProvider);
        })
        .with_envs(payglocal_envs(envs))
        .create()
}

/// The plugin with `envs` over its settings, beside another package's method.
pub fn beside_another_method(envs: &[(&str, &str)]) -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PayGlocalServiceProvider);
            providers.add(OtherMethodServiceProvider);
        })
        .with_envs(payglocal_envs(envs))
        .create()
}

/// The core alone: no payment package installed.
pub fn core_only() -> Application {
    rusty_register::testing::configure().create()
}

/// Enabled, with generated keys.
pub fn enabled() -> Application {
    storefront(&[])
}

/// Installed with none of its settings.
pub fn installed() -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PayGlocalServiceProvider);
        })
        .create()
}

/// Installed with keys, not enabled.
pub fn disabled() -> Application {
    storefront(&[("PAYGLOCAL_ENABLED", "false")])
}

/// Enabled without the merchant's private key.
pub fn without_keys() -> Application {
    storefront(&[("PAYGLOCAL_MERCHANT_PRIVATE_KEY", "")])
}

/// Enabled with keys that do not parse.
pub fn unusable_keys() -> Application {
    storefront(&[
        (
            "PAYGLOCAL_PUBLIC_KEY",
            "-----BEGIN PUBLIC KEY-----\nbm90IGEga2V5\n-----END PUBLIC KEY-----\n",
        ),
        ("PAYGLOCAL_MERCHANT_PRIVATE_KEY", "fake_private_key"),
    ])
}

/// Enabled, accepting only a currency the store does not charge in.
pub fn other_currency() -> Application {
    storefront(&[("PAYGLOCAL_ACCEPTED_CURRENCIES", "INR")])
}

/// A simple product, created and filled in by an admin through the catalog's endpoints, with
/// stock in the default inventory source.
pub async fn product(app: &Application, price: &str) -> laravel::Result<Product> {
    let admin = Admin::factory().create().await?;
    let session = json!({ auth::admin::SESSION_KEY: admin.id });
    let sku = format!("payglocal-test-{}", laravel::str::uuid().simple());

    app.post(routes::url("admin.catalog.products.store", vec![])?)
        .with_session(session.clone())
        .header("accept", "application/json")
        .json(json!({ "type": "simple", "attribute_family_id": 1, "sku": sku }))
        .await
        .assert_successful();

    let product = Product::query()
        .filter(Product::sku.eq(sku.as_str()))
        .first()
        .await?
        .expect("the product is created");

    app.put(routes::url("admin.catalog.products.update", vec![product.id.into()])?)
        .with_session(session)
        .json(json!({
            "sku": sku,
            "url_key": sku,
            "name": "PayGlocal test product",
            "short_description": "A product for PayGlocal tests.",
            "description": "A product for PayGlocal tests.",
            "price": price,
            "weight": 1,
            "channel": "default",
            "locale": "en",
            "status": 1,
            "visible_individually": 1,
            "new": 0,
            "featured": 0,
            "guest_checkout": 1,
            "inventories": { "1": 100 },
        }))
        .await
        .assert_redirect();

    Ok(product)
}

/// A guest shopping in one browser session.
pub struct Shopper<'a> {
    app: &'a Application,
    session: Mutex<Option<String>>,
    /// The buy now token of the cart being checked out, when buying now.
    buy_now: Mutex<Option<String>>,
}

impl<'a> Shopper<'a> {
    pub fn new(app: &'a Application) -> Self {
        Self {
            app,
            session: Mutex::new(None),
            buy_now: Mutex::new(None),
        }
    }

    fn cookie_name(&self) -> String {
        self.app.config().session.cookie.clone()
    }

    fn keep(&self, response: TestResponse) -> TestResponse {
        if let Some(session) = response.cookie(&self.cookie_name()) {
            *self.session.lock().unwrap() = Some(session);
        }
        response
    }

    fn with_session(&self, request: laravel::testing::TestRequest) -> laravel::testing::TestRequest {
        match self.session.lock().unwrap().clone() {
            Some(session) => request.cookie(&self.cookie_name(), session),
            None => request,
        }
    }

    pub async fn get(&self, url: &str) -> TestResponse {
        let request = self.with_session(self.app.get(url));
        self.keep(request.await)
    }

    pub async fn post_json(&self, url: &str, mut body: Value) -> TestResponse {
        if let Some(token) = self.buy_now.lock().unwrap().clone() {
            body["buy_now"] = json!(token);
        }
        let request = self.with_session(self.app.post(url).header("accept", "application/json").json(body));
        self.keep(request.await)
    }

    /// The product in the cart (or bought now), the address and free shipping. Returns the
    /// payment methods checkout lists.
    pub async fn prepare(&self, product: &Product, buy_now: bool) -> laravel::Result<Vec<String>> {
        let added = self
            .post_json(
                &routes::url("shop.api.checkout.cart.store", vec![])?,
                json!({ "product_id": product.id, "quantity": 1, "is_buy_now": i32::from(buy_now) }),
            )
            .await;
        added.assert_ok();

        if buy_now {
            let cart_id = added.json()["data"]["id"].as_u64().expect("the buy now cart has an id") as u32;
            *self.buy_now.lock().unwrap() = Some(rusty_register::checkout::cart::buy_now_token(cart_id)?);
        }

        let address = json!({
            "first_name": "Asha",
            "last_name": "Tester",
            "email": "shopper@example.test",
            "address": ["1 Test Street"],
            "city": "Mumbai",
            "postcode": "400001",
            "phone": "9800000000",
            "country": "IN",
            "state": "MH",
        });
        let mut billing = address.clone();
        billing["use_for_shipping"] = json!(true);

        self.post_json(
            &routes::url("shop.checkout.onepage.addresses.store", vec![])?,
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();

        let methods = self
            .post_json(
                &routes::url("shop.checkout.onepage.shipping_methods.store", vec![])?,
                json!({ "shipping_method": "free_free" }),
            )
            .await;
        methods.assert_ok();

        Ok(methods.json()["payment_methods"]
            .as_array()
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|method| method["method"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn choose(&self, method: &str) -> TestResponse {
        let url = routes::url("shop.checkout.onepage.payment_methods.store", vec![]).unwrap();
        self.post_json(&url, json!({ "payment": { "method": method } })).await
    }

    /// Submits the order, whatever checkout answers.
    pub async fn submit_order(&self) -> TestResponse {
        let url = routes::url("shop.checkout.onepage.orders.store", vec![]).unwrap();
        self.post_json(&url, json!({})).await
    }

    /// Places the order; returns where checkout sends the shopper.
    pub async fn place_order(&self) -> laravel::Result<String> {
        let response = self
            .post_json(&routes::url("shop.checkout.onepage.orders.store", vec![])?, json!({}))
            .await;
        response.assert_ok();

        Ok(response.json()["data"]["redirect_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }
}

/// The local path of a URL checkout or a page gave.
pub fn path_of(url: &str) -> String {
    let without_host = match url.find("://") {
        Some(scheme) => url[scheme + 3..]
            .find('/')
            .map_or("/", |path| &url[scheme + 3 + path..]),
        None => url,
    };
    without_host.to_owned()
}

/// The payment reference of a `/payglocal/pay/{reference}` URL.
pub fn reference_of(url: &str) -> String {
    let path = path_of(url);
    let path = path.split('?').next().unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// The order checkout placed for the payment page, and its PayGlocal payment.
pub async fn order_of(page_url: &str) -> laravel::Result<(Order, PayGlocalPayment)> {
    let payment = PayGlocalPayment::query()
        .filter(PayGlocalPayment::reference.eq(reference_of(page_url)))
        .first()
        .await?
        .expect("checkout opened a PayGlocal payment");
    let order = Order::find_or_fail(payment.order_key()).await?;

    Ok((order, payment))
}

/// A guest's order placed with PayGlocal; the payment page checkout sent them to.
pub async fn order_with<'a>(
    app: &'a Application,
    product: &Product,
) -> laravel::Result<(Shopper<'a>, String, Order, PayGlocalPayment)> {
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(product, false).await?;
    assert!(listed.contains(&"payglocal".to_owned()), "{listed:?}");
    shopper.choose("payglocal").await.assert_ok();
    let page = shopper.place_order().await?;
    let (order, payment) = order_of(&page).await?;

    Ok((shopper, page, order, payment))
}

pub async fn attempts_of(payment: &PayGlocalPayment) -> laravel::Result<Vec<PayGlocalAttempt>> {
    PayGlocalAttempt::query()
        .filter(PayGlocalAttempt::payment_id.eq(payment.id))
        .order_by(PayGlocalAttempt::number)
        .get()
        .await
}

pub async fn transactions_of(order: &Order) -> laravel::Result<Vec<OrderTransaction>> {
    OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await
}

pub async fn invoices_of(order: &Order) -> laravel::Result<Vec<Invoice>> {
    Invoice::query().filter(Invoice::order_id.eq(order.id)).get().await
}

pub async fn events_of(order: &Order) -> laravel::Result<Vec<PayGlocalEvent>> {
    PayGlocalEvent::query()
        .filter(PayGlocalEvent::order_id.eq(order.id as i32))
        .order_by(PayGlocalEvent::id)
        .get()
        .await
}

/// PayGlocal's callback as the shopper's browser posts it.
pub async fn post_callback(app: &Application, reference: &str, token: &str) -> TestResponse {
    app.post(format!("/payglocal/callback/{reference}"))
        .form(json!({ "x-gl-token": token }))
        .await
}

/// PayGlocal's webhook.
pub async fn post_webhook(app: &Application, path: &str, token: &str) -> TestResponse {
    app.post(path)
        .header("accept", "application/json")
        .json(json!({ "x-gl-token": token }))
        .await
}

/// The state of a settled order, printed for the report.
pub async fn evidence(scenario: &str, order: &Order, payment: &PayGlocalPayment) -> laravel::Result<()> {
    let order = Order::find_or_fail(order.id).await?;
    let payment = PayGlocalPayment::find_or_fail(payment.id).await?;
    let attempts = attempts_of(&payment).await?;
    let transactions = transactions_of(&order).await?;
    let invoices = invoices_of(&order).await?;

    println!(
        "EVIDENCE scenario={scenario} order=#{} status={} amount={} {} payment_state={} attempts={:?} transactions={:?} invoices={}",
        order.increment_id,
        order.status.unwrap_or_default(),
        payment.amount,
        payment.currency,
        payment.state,
        attempts
            .iter()
            .map(|attempt| format!("{}:{}", attempt.number, attempt.status))
            .collect::<Vec<_>>(),
        transactions
            .iter()
            .map(|transaction| format!(
                "{}:{}",
                transaction.transaction_id,
                transaction.status.clone().unwrap_or_default()
            ))
            .collect::<Vec<_>>(),
        invoices.len(),
    );

    Ok(())
}
