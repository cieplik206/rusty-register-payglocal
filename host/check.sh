#!/usr/bin/env bash
# Installs rusty-register-payglocal into a minimal store outside this repository, the way the
# README tells a store to, then checks it on a running server against an empty PostgreSQL
# database and a local stand-in of the PayGlocal API (mock_payglocal.py): the method off by
# default and without keys, listed and selected once switched on, a cart purchase settled once
# under concurrent clicks, callbacks and webhooks, a buy now purchase, the settings saved in the
# admin panel by its administrator and paid with, and nothing offered once switched off again.
#
# The shopper uses the storefront's own checkout endpoints; the stand-in plays PayGlocal with
# keys generated for this run. The only row written by hand switches off the built-in PayGlocal
# method of a core that still ships one (Admin -> Configuration -> Sales -> Payment Methods); the
# panel's settings are saved through its form.
#
# Env: POSTGRES_URL (default postgres://postgres@127.0.0.1:5432), HOST_DATABASE (default
# payglocal_host_check_<pid>, must be new), HOST_PORT (8792), MOCK_PORT (8793), WORK_DIR,
# PLUGIN_GIT_REV (install the package from GitHub at this revision instead of this checkout),
# CORE_PATH (a local core checkout to install instead of the core's main branch, e.g. one
# without the built-in method).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
POSTGRES_URL="${POSTGRES_URL:-postgres://postgres@127.0.0.1:5432}"
DATABASE="${HOST_DATABASE:-payglocal_host_check_$$}"
PORT="${HOST_PORT:-8792}"
MOCK_PORT="${MOCK_PORT:-8793}"
URL="http://127.0.0.1:$PORT"
MOCK="http://127.0.0.1:$MOCK_PORT"
WORK="${WORK_DIR:-$(mktemp -d)}"
APP="$WORK/shop"
LOGS="$WORK/logs"
KEYS="$WORK/keys"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

# A fictional merchant account, known only to the local stand-in.
MERCHANT_ID=check_merchant

[[ "$DATABASE" =~ ^payglocal_host_check[a-z0-9_]*$ && ${#DATABASE} -le 63 ]] || {
    echo "use a fresh database name starting with payglocal_host_check" >&2
    exit 2
}

step() { echo "== $*"; }
fail() {
    echo "FAILED: $*" >&2
    exit 1
}
sql() { psql "$POSTGRES_URL/$DATABASE" -Atc "$1"; }

PIDS=()
created_db=false
cleanup() {
    for pid in "${PIDS[@]}"; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    if [[ "$created_db" == true ]]; then
        psql "$POSTGRES_URL/postgres" -v ON_ERROR_STOP=1 -q -c "DROP DATABASE \"$DATABASE\""
    fi
}
trap cleanup EXIT

step "a store outside the repository: $APP"
mkdir -p "$WORK"
mkdir "$APP" "$LOGS" "$KEYS" || fail "use a fresh WORK_DIR"
cp -r "$ROOT/host/src" "$ROOT/host/Cargo.toml" "$APP/"
cp -r "$ROOT/.cargo" "$APP/.cargo"
cp "$ROOT/Cargo.lock" "$APP/Cargo.lock"
printf '\n[workspace]\n' >>"$APP/Cargo.toml"
if [[ -n "${PLUGIN_GIT_REV:-}" ]]; then
    sed -i "s|^rusty-register-payglocal = .*|rusty-register-payglocal = { git = \"https://github.com/cieplik206/rusty-register-payglocal\", rev = \"$PLUGIN_GIT_REV\" }|" "$APP/Cargo.toml"
else
    sed -i "s|^rusty-register-payglocal = .*|rusty-register-payglocal = { path = \"$ROOT\" }|" "$APP/Cargo.toml"
fi
if [[ -n "${CORE_PATH:-}" ]]; then
    # Both the store and the package take the core from this checkout.
    printf '\n[patch."https://github.com/cieplik206/rusty-register.git"]\nrusty-register = { path = "%s" }\n' \
        "$CORE_PATH" >>"$APP/Cargo.toml"
fi
grep -E '^rusty-register' "$APP/Cargo.toml"
cd "$APP"

step "build"
cargo build --quiet
BIN="$CARGO_TARGET_DIR/debug/shop"

step "routes"
"$BIN" route:list >"$LOGS/routes.txt" 2>&1 || fail "route:list: $(head -3 "$LOGS/routes.txt")"
for route in "payglocal/pay/{reference}" "payglocal/return/{reference}" "payglocal/callback/{reference}" \
    "payglocal/notifications"; do
    grep -qF "$route" "$LOGS/routes.txt" || fail "route $route is not registered"
done
if grep -qF "payglocal/redirect" "$LOGS/routes.txt"; then
    BUILT_IN=true
    echo "the core still ships the built-in method and its original URLs"
else
    BUILT_IN=false
    for route in "payglocal/callback " "payglocal/success" "payglocal/webhook"; do
        grep -qF "$route" "$LOGS/routes.txt" || fail "the original URL $route is not served by the plugin"
    done
    echo "the core has no built-in method: the plugin serves the original URLs"
fi
grep -c "payglocal" "$LOGS/routes.txt" | xargs echo "payglocal routes:"

step "publish the host's views, configure, install"
"$BIN" rusty-register:publish --no-interaction >/dev/null
cat >.env <<EOF
APP_NAME=Shop
APP_ENV=local
APP_KEY=
APP_DEBUG=true
APP_URL=$URL
APP_CURRENCY=USD
DATABASE_URL=$POSTGRES_URL/$DATABASE
QUEUE_CONNECTION=sync
SESSION_DRIVER=file
CACHE_STORE=memory
MAIL_MAILER=log
EOF
"$BIN" key:generate --no-interaction >/dev/null
psql "$POSTGRES_URL/postgres" -v ON_ERROR_STOP=1 -q \
    -c "CREATE DATABASE \"$DATABASE\" TEMPLATE template0 ENCODING 'UTF8'"
created_db=true
"$BIN" bagisto:install --no-interaction --demo-samples >"$LOGS/install.log" 2>&1 || fail "bagisto:install, see $LOGS/install.log"
for table in payglocal_payments payglocal_attempts payglocal_events; do
    [[ "$(sql "select to_regclass('$table') is not null")" == t ]] || fail "table $table missing after migrate"
done
[[ "$(sql "select count(*) from migrations where migration like '%create_payglocal_tables%'")" -eq 1 ]] \
    || fail "the package's migration was not recorded"
[[ "$(sql "select code from currencies order by id limit 1")" == USD ]] || fail "the store is not in USD"
echo "migrated: $(sql "select count(*) from migrations") migrations, package tables present"
if [[ "$BUILT_IN" == true ]]; then
    sql "insert into core_config (code, value, channel_code, created_at, updated_at)
        values ('sales.payment_methods.payglocal.active', '0', 'default', now(), now())" >/dev/null
    echo "the built-in method switched off in the store's configuration"
fi

step "keys generated for this run only"
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$KEYS/payglocal.key" 2>/dev/null
openssl pkey -in "$KEYS/payglocal.key" -pubout -out "$KEYS/payglocal.pub"
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$KEYS/merchant.key" 2>/dev/null
openssl pkey -in "$KEYS/merchant.key" -pubout -out "$KEYS/merchant.pub"
chmod 600 "$KEYS"/*.key

ACCOUNT=(PAYGLOCAL_MERCHANT_ID=$MERCHANT_ID PAYGLOCAL_PUBLIC_KEY_ID=check_public_kid
    PAYGLOCAL_PRIVATE_KEY_ID=check_private_kid PAYGLOCAL_ACCEPTED_CURRENCIES=USD)
KEY_FILES=(PAYGLOCAL_PUBLIC_KEY_FILE=$KEYS/payglocal.pub PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE=$KEYS/merchant.key)
ON=(PAYGLOCAL_ENABLED=true PAYGLOCAL_API_URL=$MOCK "${ACCOUNT[@]}" "${KEY_FILES[@]}")

step "the method off by default and without keys"
"$BIN" payglocal:check 2>&1 | tee "$LOGS/check-default.txt"
grep -q "enabled: false, available: false" "$LOGS/check-default.txt" || fail "the method is not off by default"
env PAYGLOCAL_ENABLED=true "${ACCOUNT[@]}" "$BIN" payglocal:check 2>&1 | tee "$LOGS/check-nokey.txt"
grep -q "enabled: true, available: false" "$LOGS/check-nokey.txt" || fail "missing keys do not switch the method off"
env "${ON[@]}" PAYGLOCAL_ACCEPTED_CURRENCIES=INR "$BIN" payglocal:check 2>&1 | tee "$LOGS/check-currency.txt"
grep -q "enabled: true, available: false" "$LOGS/check-currency.txt" || fail "an unaccepted store currency is offered"
env "${ON[@]}" "$BIN" payglocal:check 2>&1 | tee "$LOGS/check-on.txt"
grep -q "enabled: true, available: true" "$LOGS/check-on.txt" || fail "a complete configuration is not available"

step "local PayGlocal stand-in on $MOCK"
python3 "$ROOT/host/mock_payglocal.py" "$MOCK_PORT" "$LOGS/payglocal.jsonl" "$KEYS/payglocal.key" \
    "$KEYS/merchant.pub" "$MERCHANT_ID" 2>"$LOGS/mock.err" &
PIDS+=($!)
for _ in $(seq 50); do curl -s -o /dev/null "$MOCK/" && break; sleep 0.2; done
curl -fs -o /dev/null "$MOCK/" || fail "the stand-in did not start: $(cat "$LOGS/mock.err")"

serve() {
    local name=$1
    shift
    env "$@" "$BIN" serve --host 127.0.0.1 --port "$PORT" >"$LOGS/serve-$name.log" 2>&1 &
    SERVER=$!
    PIDS+=("$SERVER")
    for _ in $(seq 120); do curl -fs -o /dev/null "$URL/up" && return 0; sleep 1; done
    fail "the store did not start, see $LOGS/serve-$name.log"
}
stop() {
    kill "$SERVER"
    wait "$SERVER" 2>/dev/null || true
    unset 'PIDS[-1]'
}

JAR="$LOGS/cookies.txt"
TOKEN=""
BUY_NOW=""
api() {
    local body=${3:-}
    if [[ -n "$BUY_NOW" && -n "$body" ]]; then
        body=$(python3 -c 'import json,sys; b=json.loads(sys.argv[1]); b["buy_now"]=sys.argv[2]; print(json.dumps(b))' "$body" "$BUY_NOW")
    fi
    curl -s -b "$JAR" -c "$JAR" -H "Accept: application/json" -H "Content-Type: application/json" \
        -H "X-XSRF-TOKEN: $TOKEN" -X "$1" "$URL$2" ${body:+-d "$body"} "${@:4}"
}
# The host's `orders.store`, read-only on the cookie jar so concurrent calls can share it.
place_order() {
    local body='{}'
    [[ -n "$BUY_NOW" ]] && body=$(python3 -c 'import json,sys; print(json.dumps({"buy_now": sys.argv[1]}))' "$BUY_NOW")
    curl -s -b "$JAR" -H "Accept: application/json" -H "Content-Type: application/json" \
        -H "X-XSRF-TOKEN: $TOKEN" -X POST "$URL/api/checkout/onepage/orders" -d "$body" \
        | python3 -c 'import json,sys; print(json.load(sys.stdin).get("data", {}).get("redirect_url", ""))'
}
# A visitor with a cart holding one product (or a buy now cart with it), an address and free
# shipping; the payment methods checkout offers are in $LOGS/methods-$CART_ID.json.
cart_ready() {
    local buy_now=${1:-0}
    rm -f "$JAR"
    BUY_NOW=""
    curl -s -o /dev/null -c "$JAR" -b "$JAR" "$URL/"
    TOKEN=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$JAR" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
    [[ -n "$TOKEN" ]] || fail "no XSRF-TOKEN cookie from the storefront"
    api POST /api/checkout/cart "{\"product_id\": $PRODUCT, \"quantity\": 1, \"is_buy_now\": $buy_now}" >"$LOGS/cart.json"
    CART_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["id"])' "$LOGS/cart.json")
    if [[ "$buy_now" == 1 ]]; then
        BUY_NOW=$(python3 -c 'import json,sys,urllib.parse as u; r=json.load(open(sys.argv[1]))["redirect"]; print(u.parse_qs(u.urlparse(r).query)["buy_now"][0])' "$LOGS/cart.json")
        [[ -n "$BUY_NOW" ]] || fail "buy now did not answer with its token"
    fi
    local address='{"first_name":"Asha","last_name":"Tester","email":"shopper@example.test","address":["1 Test Street"],"city":"Testville","postcode":"94016","phone":"5550000000","country":"US","state":"CA"}'
    api POST /api/checkout/onepage/addresses "{\"billing\": $(sed 's/}$/,"use_for_shipping":true}/' <<<"$address"), \"shipping\": $address}" >/dev/null
    api POST /api/checkout/onepage/shipping-methods '{"shipping_method":"free_free"}' >"$LOGS/methods-$CART_ID.json"
}
offered() {
    python3 -c 'import json,sys; print(sum(m.get("method") == "payglocal" for m in json.load(open(sys.argv[1])).get("payment_methods", [])))' \
        "$LOGS/methods-$CART_ID.json"
}
select_payglocal() {
    api POST /api/checkout/onepage/payment-methods '{"payment":{"method":"payglocal"}}' -w '%{http_code}' -o /dev/null
}
location() { curl -s -o /dev/null -w '%{redirect_url}' -b "$JAR" "$URL$1"; }
initiations() { grep -c '"/gl/v1/payments/initiate/paycollect", "gid"' "$LOGS/payglocal.jsonl" || true; }
webhook() {
    curl -s -w ' %{http_code}' -H "Content-Type: application/json" -d "{\"x-gl-token\": \"$2\"}" "$URL$1"
}
counts() {
    sql "select (select count(*) from order_transactions where order_id = $1), (select count(*) from invoices where order_id = $1),
        (select status from orders where id = $1), (select state from payglocal_payments where order_id = $1)"
}

PRODUCT=$(sql "select p.id from products p join product_flat f on f.product_id = p.id
    join product_inventories i on i.product_id = p.id
    where p.type = 'simple' and f.status and f.visible_individually and f.channel = 'default' and f.locale = 'en'
      and i.qty > 5 order by p.id limit 1")
[[ -n "$PRODUCT" ]] || fail "no simple product in stock"

step "switched on: a cart purchase"
serve on "${ON[@]}"
cart_ready
[[ "$(offered)" -eq 1 ]] || fail "checkout does not list the method exactly once"
[[ "$(select_payglocal)" == 200 ]] || fail "checkout refused to select the method"
echo "checkout lists PayGlocal once and the shopper selected it"
CLICKS=()
for i in 1 2 3; do place_order >"$LOGS/order-$i.txt" & CLICKS+=($!); done
wait "${CLICKS[@]}"
cat "$LOGS"/order-*.txt
PAY_URL=$(cat "$LOGS"/order-*.txt | grep "/payglocal/pay/" | sort -u)
[[ -n "$PAY_URL" && "$(wc -l <<<"$PAY_URL")" -eq 1 ]] || fail "orders.store did not answer with one payment page"
[[ "$(sql "select count(*) from orders where cart_id = $CART_ID")" -eq 1 ]] || fail "concurrent submissions placed more than one order"
ORDER_ID=$(sql "select id from orders where cart_id = $CART_ID")
REFERENCE=$(sql "select reference from payglocal_payments where order_id = $ORDER_ID")
[[ "$PAY_URL" == "$URL/payglocal/pay/$REFERENCE" ]] || fail "orders.store sent the shopper to $PAY_URL"
[[ "$(sql "select status from orders where id = $ORDER_ID")" == pending_payment ]] || fail "the order is not waiting for payment"
[[ "$(sql "select method from order_payment where order_id = $ORDER_ID")" == payglocal ]] || fail "the order's method is not payglocal"

CLICKS=()
for i in 1 2 3; do location "/payglocal/pay/$REFERENCE" >"$LOGS/pay-$i.txt" & CLICKS+=($!); done
wait "${CLICKS[@]}"
HOSTED=$(cat "$LOGS"/pay-*.txt | sort -u)
[[ "$(wc -l <<<"$HOSTED")" -eq 1 && "$HOSTED" == "$MOCK/checkout/gl_o-chk"* ]] || fail "the clicks went to: $(cat "$LOGS"/pay-*.txt)"
[[ "$(initiations)" -eq 1 ]] || fail "concurrent clicks initiated $(initiations) times"
! grep -q '"refused"' "$LOGS/payglocal.jsonl" || fail "the stand-in refused a signature or payload"
GID=${HOSTED##*/}
TOTAL=$(sql "select to_char(base_grand_total, 'FM999999990.00') from orders where id = $ORDER_ID")
SENT=$(python3 -c 'import json,sys; e=[json.loads(l) for l in open(sys.argv[1]) if "body" in json.loads(l)][0]["body"]; print(e["paymentData"]["totalAmount"], e["paymentData"]["txnCurrency"], e["merchantCallbackURL"])' "$LOGS/payglocal.jsonl")
[[ "$SENT" == "$TOTAL USD $URL/payglocal/callback/$REFERENCE" ]] || fail "PayGlocal was asked for: $SENT (order total $TOTAL USD)"
echo "one initiation, decrypted and verified by the stand-in: $SENT"

[[ "$(location "/payglocal/return/$REFERENCE")" == "" ]] || fail "the return before payment redirected"
[[ "$(counts "$ORDER_ID")" == "0|0|pending_payment|awaiting" ]] || fail "the return alone changed the order: $(counts "$ORDER_ID")"
echo "the browser's return alone settles nothing"

curl -fs -o /dev/null -X POST "$MOCK/control/capture/$GID"
PAID_TOKEN=$(curl -fs "$MOCK/control/token/$GID")
CLICKS=()
for i in 1 2 3; do webhook /payglocal/notifications "$PAID_TOKEN" >"$LOGS/notify-$i.txt" & CLICKS+=($!); done
curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' --data-urlencode "x-gl-token=$PAID_TOKEN" \
    "$URL/payglocal/callback/$REFERENCE" >"$LOGS/callback.txt" &
CLICKS+=($!)
wait "${CLICKS[@]}"
for file in "$LOGS"/notify-*.txt "$LOGS/callback.txt"; do cat "$file"; echo; done
[[ "$(cat "$LOGS"/notify-*.txt | grep -o '"status":"order_\(paid\|already_exists\)"[^}]*} 200' | wc -l)" -eq 3 ]] || fail "a webhook was not acknowledged"
grep -q "^303 $URL/payglocal/return/$REFERENCE" "$LOGS/callback.txt" || fail "the callback did not return to the payment"
[[ "$(counts "$ORDER_ID")" == "1|1|processing|paid" ]] || fail "concurrent notifications: $(counts "$ORDER_ID")"
[[ "$(sql "select transaction_id || ' ' || status || ' ' || to_char(amount, 'FM999999990.00') from order_transactions where order_id = $ORDER_ID")" \
    == "$GID SENT_FOR_CAPTURE $TOTAL" ]] || fail "the transaction does not record the capture"
[[ "$(sql "select base_grand_total_invoiced = base_grand_total from orders where id = $ORDER_ID")" == t ]] || fail "the order is not fully invoiced"
echo "settled once under concurrent webhooks and a callback"

REPEAT=$(webhook /payglocal/notifications "$PAID_TOKEN")
[[ "$REPEAT" == *'"order_already_exists"'*' 200' ]] || fail "a repeated webhook: $REPEAT"
FORGED="${PAID_TOKEN%.*}.$(python3 -c 'import base64,os; print(base64.urlsafe_b64encode(os.urandom(256)).rstrip(b"=").decode())')"
[[ "$(webhook /payglocal/notifications "$FORGED")" == '{"status":"transaction_not_found"} 200' ]] || fail "a forged token was not ignored"
[[ "$(counts "$ORDER_ID")" == "1|1|processing|paid" ]] || fail "a repeat or a forgery changed the order: $(counts "$ORDER_ID")"
[[ "$(location "/payglocal/return/$REFERENCE")" == *"/checkout/onepage/success" ]] || fail "the paid return does not confirm"
[[ "$(curl -s -o /dev/null -w '%{http_code}' "$URL/payglocal/pay/unknown")" == 404 ]] || fail "an unknown payment page"
if [[ "$BUILT_IN" == false ]]; then
    [[ "$(webhook /payglocal/webhook "$PAID_TOKEN")" == *'"order_already_exists"'*' 200' ]] || fail "the original webhook URL"
    [[ "$(location "/payglocal/success?merchantTxnId=$(sql "select merchant_txn_id from payglocal_attempts where gid = '$GID'")")" \
        == "$URL/payglocal/return/$REFERENCE" ]] || fail "the original success URL"
    echo "the original webhook and success URLs work through the plugin"
fi
EVIDENCE=$(sql "select o.increment_id, p.reference, p.amount, p.currency, t.transaction_id, t.invoice_id, i.state, o.status
    from orders o join payglocal_payments p on p.order_id = o.id join order_transactions t on t.order_id = o.id
    join invoices i on i.id = t.invoice_id where o.id = $ORDER_ID")
echo "evidence: order|reference|amount|currency|gid|invoice|invoice state|status = $EVIDENCE"

step "switched on: a buy now purchase"
cart_ready 1
[[ "$(offered)" -eq 1 ]] || fail "buy now checkout does not list the method"
[[ "$(select_payglocal)" == 200 ]] || fail "buy now checkout refused to select the method"
BUY_URL=$(place_order)
[[ "$BUY_URL" == "$URL/payglocal/pay/"*"buy_now="* ]] || fail "buy now orders.store answered $BUY_URL"
BUY_ORDER=$(sql "select id from orders where cart_id = $CART_ID")
BUY_REFERENCE=$(sql "select reference from payglocal_payments where order_id = $BUY_ORDER")
[[ "$BUY_URL" == "$URL/payglocal/pay/$BUY_REFERENCE?"* ]] || fail "buy now went to $BUY_URL"
BUY_HOSTED=$(location "${BUY_URL#"$URL"}")
BUY_GID=${BUY_HOSTED##*/}
[[ "$BUY_GID" == gl_o-chk* && "$(initiations)" -eq 2 ]] || fail "buy now was not initiated once: $BUY_HOSTED"
curl -fs -o /dev/null -X POST "$MOCK/control/capture/$BUY_GID"
BUY_TOKEN=$(curl -fs "$MOCK/control/token/$BUY_GID")
grep -q "^303 $URL/payglocal/return/$BUY_REFERENCE" <<<"$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' \
    --data-urlencode "x-gl-token=$BUY_TOKEN" "$URL/payglocal/callback/$BUY_REFERENCE")" || fail "the buy now callback"
[[ "$(counts "$BUY_ORDER")" == "1|1|processing|paid" ]] || fail "buy now: $(counts "$BUY_ORDER")"
[[ "$(sql "select count(*) from order_transactions where order_id = $ORDER_ID")" -eq 1 ]] || fail "buy now touched the cart order"
echo "buy now order $BUY_ORDER settled by the callback"

grep -q "PRIVATE KEY" "$LOGS"/serve-on.log && fail "the store's log shows key material"
for key in "$KEYS"/*.key; do
    ! grep -qF "$(sed -n 2p "$key")" "$LOGS"/serve-on.log || fail "the store's log shows a private key"
done
stop

step "settings saved in the admin panel"
# Only the merchant's private key stays in the environment; the rest, the switch included, is
# saved through the panel's own form by the installer's default administrator. The form saves the
# other fields only with the switch on (`depends: active:1`, as in the original package). A core
# that still ships the built-in method shares that switch, so there checkout lists both methods
# until the switch is turned off again at the end of this step.
PANEL_ENV=(PAYGLOCAL_API_URL=$MOCK PAYGLOCAL_MERCHANT_PRIVATE_KEY_FILE=$KEYS/merchant.key)
serve panel "${PANEL_ENV[@]}"
ADMIN_JAR="$LOGS/admin-cookies.txt"
rm -f "$ADMIN_JAR"
curl -s -o /dev/null -c "$ADMIN_JAR" -b "$ADMIN_JAR" "$URL/admin/login"
ADMIN_TOKEN=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$ADMIN_JAR" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
LOGIN=$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' -c "$ADMIN_JAR" -b "$ADMIN_JAR" -H "X-XSRF-TOKEN: $ADMIN_TOKEN" \
    --data-urlencode email=admin@example.com --data-urlencode password=admin123 "$URL/admin/login")
[[ "$LOGIN" == "302 $URL/admin/dashboard"* ]] || fail "the administrator could not sign in: $LOGIN"
ADMIN_TOKEN=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$ADMIN_JAR" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
admin() {
    curl -s -c "$ADMIN_JAR" -b "$ADMIN_JAR" -H "X-XSRF-TOKEN: $ADMIN_TOKEN" "$@"
}
admin -o "$LOGS/form-before.html" "$URL/admin/configuration/sales/payment_methods"
grep -q "payglocal_public_key" "$LOGS/form-before.html" || fail "the panel has no PayGlocal settings"
! grep -q "merchant_private_key" "$LOGS/form-before.html" || fail "the panel offers the private key"
ACTIVE=1
FORM=$(python3 - "$ACTIVE" "$KEYS/payglocal.pub" "$MERCHANT_ID" <<'PY'
import json, sys
active, public, merchant = sys.argv[1], open(sys.argv[2]).read(), sys.argv[3]
print(json.dumps({"channel": "default", "locale": "en", "sales": {"payment_methods": {
    "payglocal": {"active": active, "title": "PayGlocal (panel)", "description": "Saved in the panel",
                  "merchant_id": merchant, "public_key_id": "check_public_kid", "private_key_id": "check_private_kid",
                  "payglocal_public_key": public, "accepted_currencies": "USD", "sandbox": "1", "sort": "2"},
    "cashondelivery": {"active": "1"}}}}))
PY
)
SAVED=$(admin -o /dev/null -w '%{http_code}' -H "Content-Type: application/json" -d "$FORM" \
    "$URL/admin/configuration/sales/payment_methods")
[[ "$SAVED" == 302 ]] || fail "the panel did not save the settings: HTTP $SAVED"
[[ "$(sql "select channel_code || '|' || coalesce(locale_code, '-') || '|' || value from core_config
    where code = 'sales.payment_methods.payglocal.title'")" == "default|en|PayGlocal (panel)" ]] \
    || fail "the title was not saved for the channel and locale"
[[ "$(sql "select channel_code || '|' || coalesce(locale_code, '-') || '|' || value from core_config
    where code = 'sales.payment_methods.payglocal.merchant_id'")" == "default|-|$MERCHANT_ID" ]] \
    || fail "the merchant id was not saved for the channel"
[[ "$(sql "select count(*) from core_config where code like 'sales.payment_methods.payglocal.%private_key'")" -eq 0 ]] \
    || fail "a private key was stored"
admin -o "$LOGS/form-after.html" "$URL/admin/configuration/sales/payment_methods?channel=default&locale=en"
grep -q "PayGlocal (panel)" "$LOGS/form-after.html" || fail "the form does not show the saved title"
for key in "$KEYS"/*.key; do
    ! grep -qF "$(sed -n 2p "$key")" "$LOGS"/form-*.html || fail "the form shows a private key"
done
env "${PANEL_ENV[@]}" "$BIN" payglocal:check 2>&1 | tee "$LOGS/check-panel.txt"
grep -q "enabled: true, available: true" "$LOGS/check-panel.txt" || fail "the panel's settings are not used"
cart_ready
# The built-in method, where the core still ships it, may be listed beside the plugin's.
[[ "$(offered)" -eq 1 || ( "$BUILT_IN" == true && "$(offered)" -eq 2 ) ]] || fail "checkout lists payglocal $(offered) times"
python3 -c 'import json,sys; m=[m for m in json.load(open(sys.argv[1]))["payment_methods"] if m["method"]=="payglocal" and "/vendor/payglocal/" in m["image"]][0]; assert m["method_title"]=="PayGlocal (panel)" and m["sort"]==2, m' \
    "$LOGS/methods-$CART_ID.json" || fail "the listing does not follow the panel"
[[ "$(select_payglocal)" == 200 ]] || fail "checkout refused the method set up in the panel"
PANEL_URL=$(place_order)
PANEL_ORDER=$(sql "select id from orders where cart_id = $CART_ID")
PANEL_REFERENCE=$(sql "select reference from payglocal_payments where order_id = $PANEL_ORDER")
[[ "$PANEL_URL" == "$URL/payglocal/pay/$PANEL_REFERENCE" ]] || fail "orders.store answered $PANEL_URL"
PANEL_HOSTED=$(location "/payglocal/pay/$PANEL_REFERENCE")
PANEL_GID=${PANEL_HOSTED##*/}
[[ "$PANEL_GID" == gl_o-chk* && "$(initiations)" -eq 3 ]] || fail "the panel's credentials did not initiate: $PANEL_HOSTED"
curl -fs -o /dev/null -X POST "$MOCK/control/capture/$PANEL_GID"
[[ "$(webhook /payglocal/notifications "$(curl -fs "$MOCK/control/token/$PANEL_GID")")" == *'"order_paid"'*' 200' ]] \
    || fail "the webhook of the panel's order"
[[ "$(counts "$PANEL_ORDER")" == "1|1|processing|paid" ]] || fail "panel: $(counts "$PANEL_ORDER")"
echo "settings saved in the panel: listed as 'PayGlocal (panel)', order $PANEL_ORDER initiated and settled with them"
if [[ "$BUILT_IN" == true ]]; then
    admin -o /dev/null -H "Content-Type: application/json" \
        -d '{"channel":"default","locale":"en","sales":{"payment_methods":{"payglocal":{"active":"0"},"cashondelivery":{"active":"1"}}}}' \
        "$URL/admin/configuration/sales/payment_methods"
    [[ "$(sql "select value from core_config where code = 'sales.payment_methods.payglocal.active'")" == 0 ]] \
        || fail "the panel's switch could not be turned off"
fi
stop

step "switched off: nothing offered, nothing placed"
# The panel still has it switched on: the environment, which takes precedence, switches it off.
serve off PAYGLOCAL_ENABLED=false "${ACCOUNT[@]}" "${KEY_FILES[@]}" PAYGLOCAL_API_URL=$MOCK
cart_ready
BEFORE=$(sql "select count(*) from orders")
[[ "$(offered)" -eq 0 ]] || fail "the switched-off method is listed"
[[ "$(select_payglocal)" != 200 ]] || fail "checkout let the shopper select the switched-off method"
[[ "$(sql "select count(*) from orders")" -eq "$BEFORE" ]] || fail "the switched-off method placed an order"
[[ "$(initiations)" -eq 3 ]] || fail "the switched-off method called PayGlocal"
stop

echo "install check passed: order $(cut -d'|' -f1 <<<"$EVIDENCE") settled once, buy now and panel settings settled, method off by default"
