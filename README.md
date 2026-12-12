# rusty-register-payglocal

[PayGlocal](https://payglocal.in) hosted checkout for [Rusty Register](https://github.com/cieplik206/rusty-register), as an installable plugin.

It replaces the PayGlocal method built into earlier versions of the core and keeps its method code, `payglocal`. Orders, payments, settings and webhooks from the built-in method keep working after the switch.

- Off until a store switches it on. Checkout lists it only when the switch is on, the credentials are complete and both keys parse, and the cart's base currency is one PayGlocal may charge in.
- Requests to PayGlocal are encrypted and signed the way PayGlocal expects: a JWE (`RSA-OAEP-256` + `A128CBC-HS256`) for PayGlocal's public key, and an RS256 JWS by the merchant's private key over its SHA-256 digest.
- An order is marked paid only after PayGlocal's status API reports the capture and the report matches the order. The status, merchant account, transaction, amount and currency must all match. Callbacks and webhooks must carry a token signed by PayGlocal. A shopper's browser coming back proves nothing on its own.
- Settings come from the environment, from the admin panel, or from both; the environment wins where both set a value. The merchant's private key comes only from the environment.

## Requirements

- Rusty Register from its `main` branch (the gateway registry `rusty_register::payment::gateways`), on laravel-rust 0.3.
- PostgreSQL.
- Rust 1.100 or newer.

## Installation

Add the plugin to the store's `Cargo.toml`:

```toml
[dependencies]
rusty-register = { git = "https://github.com/cieplik206/rusty-register.git", branch = "main" }
rusty-register-payglocal = { git = "https://github.com/cieplik206/rusty-register-payglocal.git", branch = "main" }
```

Register its service provider after the core's:

```rust
use laravel::Application;

Application::configure().with_providers(|providers| {
    providers.add(rusty_register::RustyRegisterServiceProvider);
    providers.add(rusty_register_payglocal::PayGlocalServiceProvider);
});
```

Run the migrations, which add the plugin's three tables (`payglocal_payments`, `payglocal_attempts` and `payglocal_events`). They do not change the core's tables:

```bash
cargo run -- migrate
```

The plugin's pages, logo and translations are compiled into the binary. There is nothing to publish.

Then switch it on (see below) and check what checkout will see:

```bash
cargo run -- payglocal:check
```

`payglocal:check` reports whether the method is on and available in the default channel, which API host it talks to, which currencies it accepts against the store's base currency, and whether the credentials are complete and parse. It never prints a key.

## Configuration

`examples/payglocal.env.example` lists every variable with fictitious values.

| Variable | Panel field (`sales.payment_methods.payglocal.*`) | Default |
| --- | --- | --- |
| `PAYGLOCAL_ENABLED` | `active` | off |
| `PAYGLOCAL_SANDBOX` | `sandbox` | on (`https://api.uat.payglocal.in`; off: `https://api.prod.payglocal.in`) |
| `PAYGLOCAL_MERCHANT_ID` | `merchant_id` | none |
| `PAYGLOCAL_PUBLIC_KEY_ID` | `public_key_id` | none |
| `PAYGLOCAL_PRIVATE_KEY_ID` | `private_key_id` | none |
| `PAYGLOCAL_PUBLIC_KEY` or `PAYGLOCAL_PUBLIC_KEY_FILE` | `payglocal_public_key` | none |
| `PAYGLOCAL_MERCHANT_PRIVATE_KEY` or `PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE` | none: environment only | none |
| `PAYGLOCAL_ACCEPTED_CURRENCIES` | `accepted_currencies` | `USD` |
| `PAYGLOCAL_TITLE`, `PAYGLOCAL_DESCRIPTION` | `title`, `description` (per locale) | the plugin's translations |
| `PAYGLOCAL_IMAGE_URL` | `image` | the bundled PayGlocal logo |
| `PAYGLOCAL_SORT` | `sort` | `9` |
| `PAYGLOCAL_TIMEOUT` | none | `20` seconds |
| `PAYGLOCAL_LEGACY_ROUTES` | none | see [Routes](#routes) |
| `PAYGLOCAL_API_URL` | none | none: for a local test double only |

Both keys must be RSA keys of at least 2048 bits, in PEM format. PayGlocal's public key is SPKI (`BEGIN PUBLIC KEY`). The merchant's private key is PKCS#8 (`BEGIN PRIVATE KEY`) or PKCS#1 (`BEGIN RSA PRIVATE KEY`). An inline value may hold `\n` in place of line breaks. Prefer the `_FILE` variables, pointing at files outside the web root that only the store's user can read. Keep keys out of Git: the repository's `.gitignore` ignores `.env`, `*.pem` and `*.key`.

### The admin panel

The plugin adds its section to **Configuration → Sales → Payment Methods → PayGlocal** when it boots. It replaces an entry with the same key if the core still ships one, and leaves every other entry alone. The section keeps the original package's field codes, conditions (`depends: active:1`), validation, and channel and locale scopes. Values a store saved before the switch are read as they are.

Each value is looked up in this order:

1. the environment variable, if it is set;
2. the panel's value for the channel (and for the locale, for the title and description);
3. a value saved without a channel;
4. the default.

A field that the environment sets says so in its help text, because the value saved in the panel is not used. Payments use the settings of the channel their order was placed in. That covers callbacks and webhooks too: the transaction a token names picks the channel whose PayGlocal key verifies it.

The panel prints stored values back into its page, so the merchant's private key is not part of the form. The original form's `merchant_private_key` setting is never read and never shown. If a store still holds one, `payglocal:check` says so: move the key into `PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE`, then delete the setting.

Field labels use the core's admin translations while the core has them, so they follow the admin's locale. Where the core lacks them, they use the plugin's own copies of the same strings in the store's default locale.

## Routes

| Method and path | Purpose |
| --- | --- |
| `GET /payglocal/pay/{reference}` | The order's payment page. Checkout sends the shopper here. It starts (or resumes) the hosted checkout and redirects to PayGlocal. Throttled to 20 requests a minute. |
| `GET /payglocal/return/{reference}` | Where the shopper lands back. It asks PayGlocal for the status. A paid order goes on to the order confirmation; otherwise the page shows that payment is pending, failed or unavailable, with a retry. |
| `POST /payglocal/callback/{reference}` | `merchantCallbackURL`: PayGlocal's signed `x-gl-token`, posted by the shopper's browser. |
| `POST /payglocal/notifications` | PayGlocal's webhook. |

The original package's URLs are `POST /payglocal/callback`, `GET /payglocal/success` and `POST /payglocal/webhook`. PayGlocal may still have them on file for earlier transactions. The plugin serves them as soon as the core no longer registers them itself. A core that still ships the built-in method keeps serving them with its own handlers, and the plugin leaves them alone, because two routes cannot share a path. `PAYGLOCAL_LEGACY_ROUTES=true` or `false` forces the choice.

Webhook answers are always JSON. Every answer except one has HTTP status 200:

- `order_paid` (with `order_id`): this webhook settled the order.
- `order_already_exists`: the order was already paid, including an order the original package created.
- `payment_not_confirmed`: PayGlocal does not report a capture that matches the order.
- `transaction_not_found`: the token does not verify, or it names a transaction the store does not know.
- `{"status":"error"}` with HTTP status 500: PayGlocal's status API could not be reached, so PayGlocal should retry.

## How a payment works

1. When the shopper places an order, the core creates it once and asks the plugin where to send the shopper. Inside the core's transaction, the plugin records a payment for the order and returns the stable local URL `/payglocal/pay/{reference}`. It sets the order to `pending_payment`. Nothing is sent to PayGlocal at this point.
2. The payment page claims an attempt under a row lock. Then, outside any transaction, it asks PayGlocal to initiate the hosted checkout, and records the answer under the lock. Repeated and concurrent clicks share one attempt. An unclear answer (timeout, 5xx) leaves the attempt uncertain and starts a new one next time. An attempt the shopper may still be paying through is asked about before it is replaced.
3. A callback, a webhook or the return page asks PayGlocal's status URL about the attempt. The order is settled only for `SENT_FOR_CAPTURE` with the order's merchant account, `merchantTxnId`, gid, amount and currency. Settling happens once, under locks on the payment, the attempt and the order, and it writes:
   - an invoice;
   - an order transaction (the gid, status `SENT_FOR_CAPTURE` and amount);
   - `payglocal_gid`, `payglocal_merchant_txn_id` and `payglocal_status` in the order payment's `additional`;
   - the order's move to `processing`.

   A duplicate or a concurrent notification changes nothing.
4. A mismatched capture is not settled: the plugin adds a comment to the order. A second capture of an order that is already paid is also left alone, with a comment asking for a refund.

`payglocal_events` records every callback, webhook and return, with its outcome.

## Changes from the built-in method

- The method code, the settings' codes and the order payment's `method` are unchanged.
- The cart's base currency is checked against the accepted currencies before the method is listed, not after the order is placed.
- New transactions use a `merchantTxnId` of the form `PGLO{order id}T{10 characters}`. The original package's `PGL{cart id}T…` is still recognised, so a webhook for an order the original package created answers `order_already_exists` and settles nothing again.
- The webhook's new path is `/payglocal/notifications`, and it answers `order_paid` once it settles an order. The callback's new path is `/payglocal/callback/{reference}`.
- The merchant's private key moves from the database into the environment.

## A core that still ships the built-in method

Until the core drops its built-in PayGlocal method, both are registered under the code `payglocal`, and they share the panel's settings.

- Switch the built-in method off with the panel's PayGlocal switch.
- Switch the plugin on with `PAYGLOCAL_ENABLED=true`.

If the panel's switch is turned on, both methods are listed.

On a core without the built-in method, the panel's switch and the environment work as described above.

## Development

```bash
TEST_DATABASE_URL=postgres://postgres@127.0.0.1:5432/payglocal_testing cargo test --locked
```

```bash
cargo fmt --check
```

```bash
cargo clippy --locked --all-targets -- -D warnings
```

The test suite runs the plugin in a storefront of the pinned core on PostgreSQL, against Laravel's HTTP fake standing in for PayGlocal, with keys generated by each run. It covers:

- availability;
- the cart and buy now checkouts;
- encryption and signatures;
- initiation, including concurrent requests;
- settlement: duplicates, forged tokens, mismatches, and statuses short of capture;
- the legacy URLs;
- the admin panel's settings.

Each test gets its own database copy, rolled back afterwards.

`host/check.sh` installs the plugin into a minimal store (`host/`) outside the checkout, migrates an empty PostgreSQL database and runs the store's server. It then plays the shopper and PayGlocal against it, using `host/mock_payglocal.py` with keys generated for the run. The check covers:

- the method off by default;
- listing, selection, and concurrent order submissions, clicks and notifications;
- a buy now purchase;
- the settings saved through the admin panel's form and paid with;
- the method switched off again.

It needs `psql`, `curl`, `openssl` and Python's `cryptography` package. `CORE_PATH` points it at a local core checkout instead of the core's `main` branch:

```bash
POSTGRES_URL=postgres://postgres@127.0.0.1:5432 host/check.sh
```

## License

MIT; see `LICENSE`. Parts are derived from Bagisto (`LICENSE-BAGISTO.md`); `NOTICE.md` lists them.
