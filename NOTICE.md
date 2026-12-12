# Notices

rusty-register-payglocal is an independent plugin for [Rusty Register](https://github.com/cieplik206/rusty-register). It is not affiliated with or endorsed by PayGlocal or Webkul Software.

## Bagisto

The plugin is a port of the PayGlocal payment method of Rusty Register, itself a port of Bagisto's `Webkul\PayGlocal` package. These parts are derived from Bagisto, © 2010–2025 Webkul Software, MIT licensed (see `LICENSE-BAGISTO.md`), through Rusty Register (MIT, © 2026 The Rusty Register contributors):

- the translations in `resources/lang/*.json`: the `app` strings of the package's language files, and the `admin` strings of the admin panel's PayGlocal settings, in 23 locales;
- the PayGlocal settings section of the admin panel (`src/settings.rs`): the field codes, types, scopes, conditions and validation of the package's `system.php`;
- the PayGlocal logo in `public/images/payglocal.png`, as Bagisto's theme ships it;
- the request format sent to PayGlocal (the JWE and JWS headers and claims) and the `merchantTxnId` of the original package, which the plugin still recognises.

The pages, the payment flow, the settlement, the tables and the tests are written for this plugin.

## PayGlocal

PayGlocal and its logo are trademarks of their owner, used here only to name the payment service the plugin connects to.
