#!/usr/bin/env python3
"""A local stand-in of the PayGlocal API for the install check.

It answers the initiation (`/gl/v1/payments/initiate/paycollect`) only after checking the
merchant's RS256 signature over the SHA-256 digest of the body and decrypting the JWE
(RSA-OAEP-256 + A128CBC-HS256) with the stand-in's private key, answers each transaction's
status, and appends every request to a JSON-lines log. Two control endpoints play the shopper
and PayGlocal: `POST /control/capture/{gid}` marks a transaction captured and
`GET /control/token/{gid}` returns the RS256 `x-gl-token` PayGlocal would post back. Every key
is generated for the check; it holds no real data and reaches nothing outside this machine.

    mock_payglocal.py PORT LOG PAYGLOCAL_PRIVATE_KEY MERCHANT_PUBLIC_KEY MERCHANT_ID
"""

import base64
import hashlib
import hmac
import json
import secrets
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from cryptography.hazmat.primitives import hashes, padding, serialization
from cryptography.hazmat.primitives.asymmetric import padding as rsa_padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

PORT, LOG, PRIVATE, MERCHANT_PUBLIC, MERCHANT_ID = sys.argv[1:6]
PORT = int(PORT)
with open(PRIVATE, "rb") as file:
    PRIVATE_KEY = serialization.load_pem_private_key(file.read(), password=None)
with open(MERCHANT_PUBLIC, "rb") as file:
    MERCHANT_KEY = serialization.load_pem_public_key(file.read())

LOCK = threading.Lock()
TRANSACTIONS = {}


def b64d(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def b64e(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def verify_request(body, jws):
    header, claims, signature = jws.split(".")
    MERCHANT_KEY.verify(
        b64d(signature), f"{header}.{claims}".encode(), rsa_padding.PKCS1v15(), hashes.SHA256()
    )
    header, claims = json.loads(b64d(header)), json.loads(b64d(claims))
    digest = base64.b64encode(hashlib.sha256(body.encode()).digest()).decode()
    if header.get("alg") != "RS256" or header.get("x-gl-merchantId") != MERCHANT_ID:
        raise ValueError("signature header")
    if claims.get("digest") != digest or claims.get("digestAlgorithm") != "SHA-256":
        raise ValueError("digest")


def decrypt(jwe):
    protected, wrapped, iv, ciphertext, tag = jwe.split(".")
    header = json.loads(b64d(protected))
    if header.get("alg") != "RSA-OAEP-256" or header.get("enc") != "A128CBC-HS256":
        raise ValueError("algorithms")
    if header.get("issued-by") != MERCHANT_ID:
        raise ValueError("issuer")
    key = PRIVATE_KEY.decrypt(
        b64d(wrapped),
        rsa_padding.OAEP(mgf=rsa_padding.MGF1(hashes.SHA256()), algorithm=hashes.SHA256(), label=None),
    )
    mac_key, enc_key = key[:16], key[16:]
    iv, ciphertext = b64d(iv), b64d(ciphertext)
    aad = protected.encode()
    mac = hmac.new(mac_key, aad + iv + ciphertext + (len(aad) * 8).to_bytes(8, "big"), hashlib.sha256)
    if not hmac.compare_digest(mac.digest()[:16], b64d(tag)):
        raise ValueError("tag")
    decryptor = Cipher(algorithms.AES(enc_key), modes.CBC(iv)).decryptor()
    padded = decryptor.update(ciphertext) + decryptor.finalize()
    unpadder = padding.PKCS7(128).unpadder()
    return json.loads(unpadder.update(padded) + unpadder.finalize())


def token(claims):
    header = b64e(json.dumps({"alg": "RS256", "kid": "check_public_kid"}).encode())
    payload = b64e(json.dumps(claims).encode())
    signature = PRIVATE_KEY.sign(f"{header}.{payload}".encode(), rsa_padding.PKCS1v15(), hashes.SHA256())
    return f"{header}.{payload}.{b64e(signature)}"


class PayGlocal(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body):
        data = (body if isinstance(body, str) else json.dumps(body)).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def record(self, entry):
        with LOCK, open(LOG, "a") as log:
            log.write(json.dumps({"at": time.time(), "method": self.command, "path": self.path, **entry}) + "\n")

    def do_GET(self):
        path = self.path.split("?")[0]
        parts = path.strip("/").split("/")
        if path == "/":
            return self.answer(200, {"status": "up"})
        if parts[:3] == ["gl", "v1", "payments"] and len(parts) == 5 and parts[4] == "status":
            with LOCK:
                transaction = TRANSACTIONS.get(parts[3])
            self.record({"gid": parts[3]})
            if transaction is None:
                return self.answer(404, {"status": "REQUEST_ERROR"})
            status = transaction["status"]
            return self.answer(200, {
                "gid": parts[3],
                "status": status,
                "message": f"Transaction is {status.lower()}",
                "data": {
                    "gid": parts[3],
                    "merchantTxnId": transaction["merchantTxnId"],
                    "Amount": transaction["totalAmount"],
                    "txnCurrency": transaction["txnCurrency"],
                    "x-gl-merchantId": MERCHANT_ID,
                    "status": status,
                },
            })
        if parts[:2] == ["control", "token"] and len(parts) == 3:
            with LOCK:
                transaction = TRANSACTIONS[parts[2]]
            return self.answer(200, token({
                "gid": parts[2],
                "merchantTxnId": transaction["merchantTxnId"],
                "status": transaction["status"],
                "x-gl-merchantId": MERCHANT_ID,
            }))
        if parts[:1] == ["checkout"]:
            return self.answer(200, {"page": "hosted checkout"})
        return self.answer(404, {"status": "not found"})

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        parts = self.path.split("?")[0].strip("/").split("/")
        if parts[:2] == ["control", "capture"] and len(parts) == 3:
            with LOCK:
                TRANSACTIONS[parts[2]]["status"] = "SENT_FOR_CAPTURE"
            return self.answer(200, {"status": "SENT_FOR_CAPTURE"})
        if self.path != "/gl/v1/payments/initiate/paycollect":
            return self.answer(404, {"status": "not found"})
        try:
            verify_request(body, self.headers.get("x-gl-token-external", ""))
            payload = decrypt(body)
        except Exception as error:  # noqa: BLE001 - every failure is a refused request
            self.record({"refused": type(error).__name__})
            return self.answer(401, {"status": "REQUEST_ERROR", "message": "signature or payload refused"})
        gid = "gl_o-chk" + secrets.token_hex(8)
        data = payload["paymentData"]
        with LOCK:
            TRANSACTIONS[gid] = {
                "merchantTxnId": payload["merchantTxnId"],
                "totalAmount": data["totalAmount"],
                "txnCurrency": data["txnCurrency"],
                "status": "INPROGRESS",
            }
        self.record({"gid": gid, "body": payload})
        base = f"http://127.0.0.1:{PORT}"
        return self.answer(201, {
            "gid": gid,
            "status": "CREATED",
            "data": {"redirectUrl": f"{base}/checkout/{gid}", "statusUrl": f"{base}/gl/v1/payments/{gid}/status"},
        })


ThreadingHTTPServer(("127.0.0.1", PORT), PayGlocal).serve_forever()
