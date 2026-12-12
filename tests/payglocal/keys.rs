//! RSA key pairs generated once per test run: PayGlocal's (which the store encrypts for and
//! verifies with) and the merchant's (which the store signs with). Nothing is read from disk.

use std::sync::OnceLock;

use rsa::Generate;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};

pub struct KeyPair {
    pub public: String,
    pub private: String,
}

fn generate() -> KeyPair {
    let key = rsa::PrivateKey::generate();

    KeyPair {
        public: key
            .to_public_key()
            .to_public_key_pem(LineEnding::LF)
            .expect("the public key encodes"),
        private: key
            .to_pkcs8_pem(LineEnding::LF)
            .expect("the private key encodes")
            .to_string(),
    }
}

/// PayGlocal's key pair: the store holds the public half.
pub fn pay_glocal() -> &'static KeyPair {
    static KEYS: OnceLock<KeyPair> = OnceLock::new();
    KEYS.get_or_init(generate)
}

/// The merchant's key pair: the store holds the private half, PayGlocal the public one.
pub fn merchant() -> &'static KeyPair {
    static KEYS: OnceLock<KeyPair> = OnceLock::new();
    KEYS.get_or_init(generate)
}

/// A key pair that is neither, for tokens PayGlocal did not sign.
pub fn stranger() -> &'static KeyPair {
    static KEYS: OnceLock<KeyPair> = OnceLock::new();
    KEYS.get_or_init(generate)
}
