//! 亂數、雜湊、金鑰衍生與帶驗證的加密

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{Aead, KeyInit, Payload},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub type Key = Zeroizing<[u8; 32]>;

const NONCE_LEN: usize = 24;

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    rand::fill(&mut bytes[..]);
    bytes
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn b64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub fn b64(data: &[u8]) -> String {
    STANDARD.encode(data)
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    text.split(':').map(|pair| u8::from_str_radix(pair, 16).ok()).collect()
}

/// Base32 編碼（RFC 4648，不補齊）
pub fn base32(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// argon2id，m = 64 MiB、t = 3、p = 1
fn argon2() -> Argon2<'static> {
    let params = Params::new(64 * 1024, 3, 1, Some(32)).expect("argon2 參數固定且合法");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// 產生密碼的 PHC 雜湊字串
pub fn hash_password(password: &[u8]) -> Result<String, String> {
    let salt = random_bytes::<16>();
    argon2().hash_password_with_salt(password, &salt).map(|hash| hash.to_string()).map_err(|e| e.to_string())
}

pub fn verify_password(password: &[u8], phc: &str) -> bool {
    argon2().verify_password(password, phc).is_ok()
}

/// 由密碼衍生包裝金鑰
pub fn derive_kek(password: &[u8], salt: &[u8]) -> Result<Key, String> {
    let mut key = Zeroizing::new([0u8; 32]);
    argon2().hash_password_into(password, salt, &mut key[..]).map_err(|e| e.to_string())?;
    Ok(key)
}

/// 加密後回傳 nonce 接密文
pub fn seal(key: &Key, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new((&**key).into());
    let nonce = random_bytes::<NONCE_LEN>();
    let sealed = cipher.encrypt((&nonce).into(), Payload { msg: plaintext, aad }).expect("加密不會失敗");
    [&nonce[..], &sealed].concat()
}

/// 解開 nonce 接密文；金鑰、關聯資料或內容不符時回傳 None
pub fn open(key: &Key, aad: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if sealed.len() < NONCE_LEN {
        return None;
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().ok()?;
    let cipher = XChaCha20Poly1305::new((&**key).into());
    cipher.decrypt((&nonce).into(), Payload { msg: ciphertext, aad }).ok().map(Zeroizing::new)
}
