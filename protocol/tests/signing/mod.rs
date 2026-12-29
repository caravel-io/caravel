//! Signs releases as minisign does, for tests: here and in those of the server.

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use blake2::{Blake2b512, Digest as _};

pub struct Signer {
    key: Ed25519KeyPair,
    id: [u8; 8],
}

#[allow(dead_code)]
impl Signer {
    pub fn new(seed: [u8; 32]) -> Self {
        Self {
            key: Ed25519KeyPair::from_seed_unchecked(&seed).unwrap(),
            id: [seed[0]; 8],
        }
    }

    /// The one in `test-keys.txt`, which only builds for tests accept. It is no secret. `tests/distro/test.key` is the same one.
    pub fn test() -> Self {
        let seed = [
            0x81, 0x7f, 0x13, 0x05, 0xc7, 0x88, 0x2f, 0x84, 0xf5, 0x66, 0xeb, 0x2b, 0x7d, 0x48,
            0xc8, 0x64, 0xf9, 0x08, 0x84, 0xab, 0x96, 0xdb, 0xd1, 0x1e, 0xf8, 0xfb, 0x9c, 0xac,
            0xee, 0x01, 0x36, 0x5e,
        ];
        let id = [0x2d, 0x43, 0x2b, 0x57, 0xd9, 0x97, 0x7b, 0x1f];
        Self {
            id,
            ..Self::new(seed)
        }
    }

    pub fn public(&self) -> String {
        STANDARD.encode([b"Ed", &self.id[..], self.key.public_key().as_ref()].concat())
    }

    pub fn sign(&self, text: &str) -> String {
        let signature = self.key.sign(&Blake2b512::digest(text.as_bytes()));
        let comment = "for tests";
        let all = self
            .key
            .sign(&[signature.as_ref(), comment.as_bytes()].concat());
        let first = STANDARD.encode([b"ED", &self.id[..], signature.as_ref()].concat());
        format!(
            "untrusted comment: for tests\n{first}\ntrusted comment: {comment}\n{}\n",
            STANDARD.encode(all.as_ref())
        )
    }
}
