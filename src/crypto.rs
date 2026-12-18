//! NetEase eapi / weapi cryptography. No secrets are logged.
use aes::cipher::{BlockEncrypt, KeyInit};
use aes::{Aes128, Block};
use base64::Engine;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use num_traits::Num;
use rand::distributions::Alphanumeric;
use rand::Rng;

const EAPI_KEY: &[u8; 16] = b"e82ckenh8dichen8";
const WEB_NONCE: &[u8; 16] = b"0CoJUm6Qyw8W8jud";
const WEB_IV: &[u8; 16] = b"0102030405060708";
const RSA_MODULUS_HEX: &str = "00e0b509f6259df8642dbc35662901477df22677ec152b5ff68ace615bb7b725152b3ab17a876aea8a5aa76d2e417629ec4ee341f56135fccf695280104e0312ecbda92557c93870114af6c9d05c4f7f0c3685b7a46bee255932575cce10b424d813cfe4875d3e82047b97ddef52741d546b8e289dc6935b3ece0462db0a22b8e7";

fn md5_hex(text: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn md5_lower(text: &str) -> String {
    md5_hex(text)
}

fn pkcs7(data: &[u8]) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    let mut out = data.to_vec();
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out
}

fn aes_ecb_encrypt(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("key");
    let padded = pkcs7(data);
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks(16) {
        let mut block = Block::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
    }
    out
}

fn aes_cbc_encrypt(data: &[u8], key: &[u8], iv: &[u8; 16]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("key");
    let padded = pkcs7(data);
    let mut prev = *iv;
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks(16) {
        let mut block = Block::clone_from_slice(chunk);
        for i in 0..16 {
            block[i] ^= prev[i];
        }
        cipher.encrypt_block(&mut block);
        prev.copy_from_slice(&block);
        out.extend_from_slice(&block);
    }
    out
}

fn aes_cbc_encrypt_b64(text: &str, key: &[u8]) -> String {
    let enc = aes_cbc_encrypt(text.as_bytes(), key, WEB_IV);
    base64::engine::general_purpose::STANDARD.encode(enc)
}

/// eapi: AES-128-ECB + MD5 path digest, output uppercase hex.
pub fn eapi_params(url: &str, payload: &serde_json::Value) -> String {
    let path = url::Url::parse(url)
        .map(|u| u.path().replace("/eapi/", "/api/"))
        .unwrap_or_else(|_| "/api/".to_string());
    let text = serde_json::to_string(payload).unwrap_or_default();
    let digest = md5_hex(&format!("nobody{path}use{text}md5forencrypt"));
    let msg = format!("{path}-36cd479b6b5-{text}-36cd479b6b5-{digest}");
    hex::encode_upper(aes_ecb_encrypt(msg.as_bytes(), EAPI_KEY))
}

fn rsa_enc_sec_key(secret: &str) -> String {
    let modulus = BigUint::from_str_radix(RSA_MODULUS_HEX, 16).expect("modulus");
    let reversed: String = secret.chars().rev().collect();
    let m = BigUint::from_bytes_be(reversed.as_bytes());
    let e = BigUint::from(65537u32);
    let enc = m.modpow(&e, &modulus);
    let bytes = enc.to_bytes_be();
    let mut s = hex::encode(bytes);
    while s.len() < 256 {
        s.insert(0, '0');
    }
    s
}

/// weapi: double AES-128-CBC + RSA encSecKey.
pub fn weapi_form(payload: &serde_json::Value) -> Vec<(&'static str, String)> {
    let secret: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(16)
        .map(char::from)
        .collect();
    let text = serde_json::to_string(payload).unwrap_or_default();
    let first = aes_cbc_encrypt_b64(&text, WEB_NONCE);
    let params = aes_cbc_encrypt_b64(&first, secret.as_bytes());
    let enc_sec_key = rsa_enc_sec_key(&secret);
    vec![("params", params), ("encSecKey", enc_sec_key)]
}
