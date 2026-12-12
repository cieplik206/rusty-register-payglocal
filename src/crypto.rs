//! PayGlocal's JOSE: requests are encrypted (JWE, RSA-OAEP-256 + A128CBC-HS256) for PayGlocal's
//! public key and signed (JWS, RS256) with the merchant's private key; the tokens PayGlocal posts
//! back are JWS it signs (RS256) and the store verifies with PayGlocal's public key.
//!
//! Ported from the original package's `Crypto` class (web-token's `JWEBuilder` and `JWSBuilder`).

use std::sync::Arc;

use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256, RsaKeyPair, UnparsedPublicKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::traits::PublicKeyParts;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// `Crypto::TOKEN_EXPIRY`: PayGlocal reads `exp` as a lifetime in milliseconds, not a time.
pub const TOKEN_EXPIRY: u64 = 300_000;

/// `Crypto::DIGEST_ALGORITHM`: the digest named in the JWS payload.
pub const DIGEST_ALGORITHM: &str = "SHA-256";

/// The smallest RSA modulus RS256 and RSA-OAEP-256 are used with, in bytes.
const MINIMUM_MODULUS: usize = 256;

/// Why a PEM key cannot be used.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeyError {
    #[error("it is not PEM text")]
    NotPem,
    #[error("it is a `{0}` PEM, not the expected key type")]
    WrongLabel(String),
    #[error("it is not an RSA key of 2048 bits or more")]
    NotRsa,
}

/// Why a token or a JWE cannot be read.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TokenError {
    #[error("the token is not a compact JOSE serialization")]
    Malformed,
    #[error("the token names the algorithm {0:?}")]
    Algorithm(String),
    #[error("the signature does not verify")]
    Signature,
    #[error("the token carries no claims")]
    NoClaims,
    #[error("the content cannot be decrypted")]
    Decryption,
}

/// PayGlocal's public key: SubjectPublicKeyInfo (`-----BEGIN PUBLIC KEY-----`) of an RSA key.
#[derive(Clone)]
pub struct PayGlocalKey {
    encryption: rsa::PublicKey,
    /// The PKCS#1 `RSAPublicKey` ring verifies with.
    verification: Arc<[u8]>,
}

impl PayGlocalKey {
    pub fn from_pem(pem: &str) -> Result<Self, KeyError> {
        let (label, der) = pem_rfc7468::decode_vec(pem.trim().as_bytes()).map_err(|_| KeyError::NotPem)?;

        if label != "PUBLIC KEY" {
            return Err(KeyError::WrongLabel(label.to_owned()));
        }

        let info = spki::SubjectPublicKeyInfoRef::try_from(der.as_slice()).map_err(|_| KeyError::NotRsa)?;
        let verification: Arc<[u8]> = info.subject_public_key.raw_bytes().into();
        let encryption = rsa::PublicKey::from_public_key_der(&der).map_err(|_| KeyError::NotRsa)?;

        if encryption.size() < MINIMUM_MODULUS {
            return Err(KeyError::NotRsa);
        }

        Ok(Self {
            encryption,
            verification,
        })
    }
}

/// The merchant's RSA private key, PKCS#8 (`PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`).
#[derive(Clone)]
pub struct MerchantKey(Arc<RsaKeyPair>);

impl MerchantKey {
    pub fn from_pem(pem: &str) -> Result<Self, KeyError> {
        let (label, der) = pem_rfc7468::decode_vec(pem.trim().as_bytes()).map_err(|_| KeyError::NotPem)?;

        let pair = match label {
            "PRIVATE KEY" => RsaKeyPair::from_pkcs8(&der),
            "RSA PRIVATE KEY" => RsaKeyPair::from_der(&der),
            other => return Err(KeyError::WrongLabel(other.to_owned())),
        }
        .map_err(|_| KeyError::NotRsa)?;

        if pair.public().modulus_len() < MINIMUM_MODULUS {
            return Err(KeyError::NotRsa);
        }

        Ok(Self(Arc::new(pair)))
    }

    /// An RS256 signature of the input.
    fn sign(&self, input: &[u8]) -> Result<Vec<u8>, ring::error::Unspecified> {
        let mut signature = vec![0u8; self.0.public().modulus_len()];
        self.0
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), input, &mut signature)?;
        Ok(signature)
    }
}

/// A compact JWS (RS256) of the claims under the protected header, signed with the key. The
/// header's `alg` is set to `RS256`.
pub fn sign_compact(header: &Value, claims: &Value, key: &MerchantKey) -> Result<String, TokenError> {
    let mut header = header.clone();
    header["alg"] = json!("RS256");

    let signing_input = format!(
        "{}.{}",
        base64url(header.to_string().as_bytes()),
        base64url(claims.to_string().as_bytes())
    );
    let signature = key.sign(signing_input.as_bytes()).map_err(|_| TokenError::Signature)?;

    Ok(format!("{signing_input}.{}", base64url(&signature)))
}

/// `Crypto::verify($token)`: the claims of a compact JWS that PayGlocal signed (RS256) with the
/// key the store holds as PayGlocal's. Only an object of claims is accepted.
pub fn verify(token: &str, key: &PayGlocalKey) -> Result<Value, TokenError> {
    let parts: Vec<&str> = token.trim().split('.').collect();
    let [header, payload, signature] = parts[..] else {
        return Err(TokenError::Malformed);
    };

    let protected: Value = serde_json::from_slice(&decode(header)?).map_err(|_| TokenError::Malformed)?;

    if protected["alg"].as_str() != Some("RS256") {
        return Err(TokenError::Algorithm(
            protected["alg"].as_str().unwrap_or_default().to_owned(),
        ));
    }

    let signing_input = format!("{header}.{payload}");
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &key.verification[..])
        .verify(signing_input.as_bytes(), &decode(signature)?)
        .map_err(|_| TokenError::Signature)?;

    serde_json::from_slice::<Value>(&decode(payload)?)
        .ok()
        .filter(|claims| claims.as_object().is_some_and(|claims| !claims.is_empty()))
        .ok_or(TokenError::NoClaims)
}

/// `Crypto::encrypt($payload)`: the payload as a compact JWE for PayGlocal's public key, the
/// content encryption key wrapped with RSA-OAEP-256 and the content sealed with A128CBC-HS256
/// (RFC 7516, RFC 7518 §5.2.3).
pub fn encrypt(payload: &Value, key: &PayGlocalKey, public_key_id: &str, merchant_id: &str) -> Result<String, String> {
    let header = json!({
        "alg": "RSA-OAEP-256",
        "enc": "A128CBC-HS256",
        "kid": public_key_id,
        "iat": timestamp(),
        "exp": TOKEN_EXPIRY,
        "issued-by": merchant_id,
    });
    let protected = base64url(header.to_string().as_bytes());

    let random = SystemRandom::new();
    let mut content_key = [0u8; 32];
    let mut iv = [0u8; 16];
    random
        .fill(&mut content_key)
        .map_err(|_| "no randomness for the JWE key".to_owned())?;
    random
        .fill(&mut iv)
        .map_err(|_| "no randomness for the JWE IV".to_owned())?;
    let (mac_key, encryption_key) = content_key.split_at(16);

    let wrapped_key = key
        .encryption
        .oaep_encrypt::<Sha256>(&content_key)
        .map_err(|error| error.to_string())?;

    let ciphertext = cbc::Encryptor::<aes::Aes128>::new_from_slices(encryption_key, &iv)
        .map_err(|error| error.to_string())?
        .encrypt_padded_vec::<Pkcs7>(payload.to_string().as_bytes());

    let tag = authentication_tag(mac_key, protected.as_bytes(), &iv, &ciphertext);

    Ok([
        protected,
        base64url(&wrapped_key),
        base64url(&iv),
        base64url(&ciphertext),
        base64url(&tag),
    ]
    .join("."))
}

/// The JWE's protected header and payload, decrypted with the RSA private key it was encrypted
/// for (PKCS#8 PEM). PayGlocal does this to a request; the plugin's tests do it to check one.
pub fn decrypt(jwe: &str, private_key_pem: &str) -> Result<(Value, Value), TokenError> {
    use rsa::pkcs8::DecodePrivateKey;

    let parts: Vec<&str> = jwe.trim().split('.').collect();
    let [protected, wrapped_key, iv, ciphertext, tag] = parts[..] else {
        return Err(TokenError::Malformed);
    };

    let header: Value = serde_json::from_slice(&decode(protected)?).map_err(|_| TokenError::Malformed)?;
    if header["alg"] != "RSA-OAEP-256" || header["enc"] != "A128CBC-HS256" {
        return Err(TokenError::Algorithm(
            header["alg"].as_str().unwrap_or_default().to_owned(),
        ));
    }

    let private_key = rsa::PrivateKey::from_pkcs8_pem(private_key_pem.trim()).map_err(|_| TokenError::Decryption)?;
    let content_key = private_key
        .oaep_decrypt::<Sha256>(&decode(wrapped_key)?)
        .map_err(|_| TokenError::Decryption)?;
    if content_key.len() != 32 {
        return Err(TokenError::Decryption);
    }
    let (mac_key, encryption_key) = content_key.split_at(16);
    let iv = decode(iv)?;
    let ciphertext = decode(ciphertext)?;

    let expected = authentication_tag(mac_key, protected.as_bytes(), &iv, &ciphertext);
    if !constant_time_eq(&expected, &decode(tag)?) {
        return Err(TokenError::Decryption);
    }

    let plaintext = cbc::Decryptor::<aes::Aes128>::new_from_slices(encryption_key, &iv)
        .map_err(|_| TokenError::Decryption)?
        .decrypt_padded_vec::<Pkcs7>(&ciphertext)
        .map_err(|_| TokenError::Decryption)?;

    let payload = serde_json::from_slice(&plaintext).map_err(|_| TokenError::Decryption)?;

    Ok((header, payload))
}

/// `Crypto::sign($jwe)`: the compact JWS (RS256) of a SHA-256 digest of the JWE, signed with the
/// merchant's private key, which PayGlocal reads from `x-gl-token-external`.
pub fn sign_request(jwe: &str, key: &MerchantKey, private_key_id: &str, merchant_id: &str) -> Result<String, String> {
    let header = json!({
        "alg": "RS256",
        "kid": private_key_id,
        "x-gl-merchantId": merchant_id,
        "issued-by": merchant_id,
        "is-digested": "true",
        "x-gl-enc": "true",
    });
    let claims = json!({
        "digest": STANDARD.encode(Sha256::digest(jwe.as_bytes())),
        "digestAlgorithm": DIGEST_ALGORITHM,
        "iat": timestamp(),
        "exp": TOKEN_EXPIRY,
    });

    sign_compact(&header, &claims, key).map_err(|error| error.to_string())
}

/// The digest `sign_request` signs for a body, as PayGlocal checks it.
pub fn digest(body: &str) -> String {
    STANDARD.encode(Sha256::digest(body.as_bytes()))
}

/// The claims of a JWS without verifying it, for a test double reading `x-gl-token-external`.
pub fn unverified_parts(token: &str) -> Result<(Value, Value), TokenError> {
    let parts: Vec<&str> = token.trim().split('.').collect();
    let [header, payload, _] = parts[..] else {
        return Err(TokenError::Malformed);
    };

    Ok((
        serde_json::from_slice(&decode(header)?).map_err(|_| TokenError::Malformed)?,
        serde_json::from_slice(&decode(payload)?).map_err(|_| TokenError::Malformed)?,
    ))
}

/// A128CBC-HS256's tag: the first half of HMAC-SHA256 over the AAD, the IV, the ciphertext and
/// the AAD's length in bits.
fn authentication_tag(mac_key: &[u8], additional_data: &[u8], iv: &[u8], ciphertext: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(mac_key).expect("HMAC accepts keys of any length");
    mac.update(additional_data);
    mac.update(iv);
    mac.update(ciphertext);
    mac.update(&((additional_data.len() as u64) * 8).to_be_bytes());

    mac.finalize().into_bytes()[..16].to_vec()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// `Crypto::timestamp()`: the current epoch in milliseconds, as a string.
fn timestamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default()
        .to_string()
}

fn decode(part: &str) -> Result<Vec<u8>, TokenError> {
    URL_SAFE_NO_PAD
        .decode(part.trim_end_matches('='))
        .map_err(|_| TokenError::Malformed)
}

/// Base64url without padding, as JOSE serializes every part.
pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}
