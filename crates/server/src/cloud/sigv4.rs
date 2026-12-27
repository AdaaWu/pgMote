//! AWS 簽章第 4 版，只簽送到根路徑的表單請求

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::crypto;

pub const CONTENT_TYPE: &str = "application/x-www-form-urlencoded; charset=utf-8";

pub struct Signing<'a> {
    pub access_key: &'a str,
    pub secret_key: &'a str,
    pub session_token: Option<&'a str>,
    pub host: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    /// 例：20150830T123600Z
    pub time: &'a str,
    pub body: &'a str,
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn mac(key: &[u8], message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 接受任何長度的金鑰");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// 算出 Authorization 標頭
pub fn authorization(s: &Signing<'_>) -> String {
    let mut headers = format!("content-type:{CONTENT_TYPE}\nhost:{}\nx-amz-date:{}\n", s.host, s.time);
    let mut signed = "content-type;host;x-amz-date".to_owned();
    if let Some(token) = s.session_token {
        headers.push_str(&format!("x-amz-security-token:{token}\n"));
        signed.push_str(";x-amz-security-token");
    }
    let body = hex(&crypto::sha256(s.body.as_bytes()));
    let request = hex(&crypto::sha256(format!("POST\n/\n\n{headers}\n{signed}\n{body}").as_bytes()));

    let day = &s.time[..8];
    let scope = format!("{day}/{}/{}/aws4_request", s.region, s.service);
    let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{request}", s.time);
    let key = [day, s.region, s.service, "aws4_request"]
        .iter()
        .fold(format!("AWS4{}", s.secret_key).into_bytes(), |key, part| mac(&key, part));
    let signature = hex(&mac(&key, &to_sign));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", s.access_key)
}
