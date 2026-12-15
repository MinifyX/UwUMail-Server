//! The encryption of UwUDocs' sealed API, copied from UwUDocs so both sides stay byte for byte
//! the same: `crates/uwudocs-crypto/src/lib.rs` (`Key`, chunked XChaCha20-Poly1305) and
//! `crates/uwudocs-crypto/src/transport.rs` (HPKE, RFC 9180: X25519, HKDF-SHA256,
//! ChaCha20-Poly1305). A change there has to be made here as well.
//!
//! The server half (opening a request, sealing a reply) is only built for tests and the fake.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem, OpModeS, Serializable};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Plaintext bytes per chunk.
pub const CHUNK: usize = 64 * 1024;
/// 19 random bytes, then the chunk counter (4 bytes, big endian), then 1 if it is the last chunk.
const PREFIX_LEN: usize = 19;

type K = X25519HkdfSha256;
const INFO: &[u8] = b"uwudocs transport v1";
#[cfg(any(test, feature = "fake"))]
const ENC_LEN: usize = 32;
const REQUEST_AAD: &[u8] = b"request";
const RESPONSE_AAD: &[u8] = b"response";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Wrong key, or the data was changed.
    Decrypt,
    /// Not something this code wrote.
    Format,
}

fn cipher(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new_from_slice(key).expect("32-byte key")
}

/// A 256-bit secret key. Wiped from memory when dropped.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Key([u8; 32]);

// Never print key bytes, also not in a panic message.
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    /// Encrypts a document in chunks; truncation, reordering and appending are detected.
    #[cfg(any(test, feature = "fake"))]
    pub fn encrypt_chunked(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let mut prefix = [0u8; PREFIX_LEN];
        getrandom::fill(&mut prefix).expect("system random number generator");
        let c = cipher(&self.0);
        let chunks: Vec<&[u8]> = if plaintext.is_empty() { vec![&[]] } else { plaintext.chunks(CHUNK).collect() };
        let mut out = Vec::with_capacity(PREFIX_LEN + plaintext.len() + chunks.len() * TAG_LEN);
        out.extend_from_slice(&prefix);
        for (i, chunk) in chunks.iter().enumerate() {
            let nonce = chunk_nonce(&prefix, i, i + 1 == chunks.len()).expect("fewer than 2^32 chunks");
            out.extend(c.encrypt(&nonce, Payload { msg: chunk, aad }).expect("encryption of in-memory data"));
        }
        out
    }

    pub fn decrypt_chunked(&self, aad: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        if data.len() < PREFIX_LEN + TAG_LEN {
            return Err(Error::Format);
        }
        let (prefix, body) = data.split_at(PREFIX_LEN);
        let prefix: [u8; PREFIX_LEN] = prefix.try_into().map_err(|_| Error::Format)?;
        let c = cipher(&self.0);
        let chunks: Vec<&[u8]> = body.chunks(CHUNK + TAG_LEN).collect();
        let mut out = Zeroizing::new(Vec::with_capacity(body.len()));
        for (i, chunk) in chunks.iter().enumerate() {
            let nonce = chunk_nonce(&prefix, i, i + 1 == chunks.len()).ok_or(Error::Format)?;
            let plain = c.decrypt(&nonce, Payload { msg: chunk, aad }).map_err(|_| Error::Decrypt)?;
            out.extend_from_slice(&plain);
        }
        Ok(out)
    }
}

fn chunk_nonce(prefix: &[u8; PREFIX_LEN], index: usize, last: bool) -> Option<XNonce> {
    let mut n = [0u8; NONCE_LEN];
    n[..PREFIX_LEN].copy_from_slice(prefix);
    n[PREFIX_LEN..PREFIX_LEN + 4].copy_from_slice(&u32::try_from(index).ok()?.to_be_bytes());
    n[NONCE_LEN - 1] = u8::from(last);
    Some(XNonce::from(n))
}

/// Seals a request to a public key (the server's transport key, or the owner's intake key).
/// Returns the bytes to send and the key that opens the reply.
pub fn seal_request(public: &[u8], plaintext: &[u8]) -> Result<(Vec<u8>, ResponseKey), Error> {
    let pk = <K as Kem>::PublicKey::from_bytes(public).map_err(|_| Error::Format)?;
    let (enc, mut ctx) =
        hpke::setup_sender::<ChaCha20Poly1305, HkdfSha256, K>(&OpModeS::Base, &pk, INFO).map_err(|_| Error::Format)?;
    let ct = ctx.seal(plaintext, REQUEST_AAD).map_err(|_| Error::Format)?;
    let mut rk = [0u8; 32];
    ctx.export(RESPONSE_AAD, &mut rk).map_err(|_| Error::Format)?;
    Ok(([enc.to_bytes().as_slice(), &ct].concat(), ResponseKey(Key(rk))))
}

/// Seals and opens the one reply to one request.
#[derive(Debug)]
pub struct ResponseKey(Key);

impl ResponseKey {
    #[cfg(any(test, feature = "fake"))]
    pub fn seal(&self, plaintext: &[u8]) -> Vec<u8> {
        self.0.encrypt_chunked(RESPONSE_AAD, plaintext)
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.decrypt_chunked(RESPONSE_AAD, sealed)
    }
}

/// A server's key pair: UwUDocs' transport key, or an owner's intake key.
#[cfg(any(test, feature = "fake"))]
pub struct ServerKey {
    sk: <K as Kem>::PrivateKey,
    pk: <K as Kem>::PublicKey,
}

#[cfg(any(test, feature = "fake"))]
impl ServerKey {
    pub fn generate() -> Self {
        let (sk, pk) = K::gen_keypair();
        Self { sk, pk }
    }

    pub fn public_bytes(&self) -> Vec<u8> {
        self.pk.to_bytes().to_vec()
    }

    /// Opens a request: the plaintext and the key to seal the reply with.
    pub fn open_request(&self, wire: &[u8]) -> Result<(Zeroizing<Vec<u8>>, ResponseKey), Error> {
        if wire.len() < ENC_LEN {
            return Err(Error::Format);
        }
        let (enc_bytes, ct) = wire.split_at(ENC_LEN);
        let enc = <K as Kem>::EncappedKey::from_bytes(enc_bytes).map_err(|_| Error::Format)?;
        let mut ctx =
            hpke::setup_receiver::<ChaCha20Poly1305, HkdfSha256, K>(&hpke::OpModeR::Base, &self.sk, &enc, INFO)
                .map_err(|_| Error::Decrypt)?;
        let plain = ctx.open(ct, REQUEST_AAD).map_err(|_| Error::Decrypt)?;
        let mut rk = [0u8; 32];
        ctx.export(RESPONSE_AAD, &mut rk).map_err(|_| Error::Decrypt)?;
        Ok((Zeroizing::new(plain), ResponseKey(Key(rk))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_response_roundtrip() {
        let server = ServerKey::generate();
        let (wire, client_rk) = seal_request(&server.public_bytes(), b"POST /api/intake").unwrap();
        let (plain, server_rk) = server.open_request(&wire).unwrap();
        assert_eq!(&**plain, b"POST /api/intake");
        let reply = server_rk.seal(b"{}");
        assert_eq!(&**client_rk.open(&reply).unwrap(), b"{}");
    }

    #[test]
    fn other_server_or_tampering_fails() {
        let server = ServerKey::generate();
        let (mut wire, rk) = seal_request(&server.public_bytes(), b"x").unwrap();
        assert_eq!(ServerKey::generate().open_request(&wire).unwrap_err(), Error::Decrypt);
        let last = wire.len() - 1;
        wire[last] ^= 1;
        assert_eq!(server.open_request(&wire).unwrap_err(), Error::Decrypt);
        // A reply sealed for another request does not open.
        let (_, other) = seal_request(&server.public_bytes(), b"y").unwrap();
        assert!(rk.open(&other.seal(b"z")).is_err());
    }

    #[test]
    fn chunked_roundtrip_at_boundaries_and_truncation() {
        let k = Key([7; 32]);
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let ct = k.encrypt_chunked(b"d", &data);
            assert_eq!(&**k.decrypt_chunked(b"d", &ct).unwrap(), &data[..], "len {len}");
        }
        let ct = k.encrypt_chunked(b"d", &vec![7u8; 2 * CHUNK + 5]);
        // Dropping the last chunk leaves a full-looking stream whose last chunk is not marked last.
        let truncated = &ct[..PREFIX_LEN + 2 * (CHUNK + TAG_LEN)];
        assert_eq!(k.decrypt_chunked(b"d", truncated).unwrap_err(), Error::Decrypt);
        assert_eq!(k.decrypt_chunked(b"other", &ct).unwrap_err(), Error::Decrypt);
    }
}
