//! ID token 的驗證：簽章與每一項必要的聲明

use pgmote_shared::LoginProblem;
use ring::signature::{self, RsaParameters, RsaPublicKeyComponents, UnparsedPublicKey, VerificationAlgorithm};
use serde::Deserialize;
use serde_json::Value;
use subtle::ConstantTimeEq;

use crate::crypto::b64url_decode;

/// 兩邊時鐘可以差多少秒
const LEEWAY: i64 = 60;

enum Material {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    P256(Vec<u8>),
    P384(Vec<u8>),
    Ed25519(Vec<u8>),
}

/// 身分提供者的一把公鑰
pub struct Jwk {
    id: Option<String>,
    algorithm: Option<String>,
    material: Material,
}

fn point(key: &Value, length: usize) -> Option<Vec<u8>> {
    let part = |name: &str| b64url_decode(key[name].as_str()?).filter(|bytes| bytes.len() == length);
    Some([vec![4], part("x")?, part("y")?].concat())
}

impl Jwk {
    fn read(key: &Value) -> Option<Self> {
        if key["use"].as_str().is_some_and(|usage| usage != "sig") {
            return None;
        }
        let number = |name: &str| {
            let bytes = b64url_decode(key[name].as_str()?)?;
            Some(bytes.into_iter().skip_while(|byte| *byte == 0).collect::<Vec<_>>())
        };
        let material = match (key["kty"].as_str()?, key["crv"].as_str()) {
            ("RSA", _) => Material::Rsa { n: number("n")?, e: number("e")? },
            ("EC", Some("P-256")) => Material::P256(point(key, 32)?),
            ("EC", Some("P-384")) => Material::P384(point(key, 48)?),
            ("OKP", Some("Ed25519")) => Material::Ed25519(b64url_decode(key["x"].as_str()?)?),
            _ => return None,
        };
        let text = |name: &str| key[name].as_str().map(str::to_owned);
        Some(Self { id: text("kid"), algorithm: text("alg"), material })
    }

    /// 演算法由公鑰的種類決定，token 自己寫的只用來確認一致
    fn verify(&self, algorithm: &str, message: &[u8], signature: &[u8]) -> bool {
        if self.algorithm.as_deref().is_some_and(|expected| expected != algorithm) {
            return false;
        }
        let rsa = |n: &Vec<u8>, e: &Vec<u8>, parameters: &'static RsaParameters| {
            RsaPublicKeyComponents { n, e }.verify(parameters, message, signature).is_ok()
        };
        let curve = |key: &Vec<u8>, kind: &'static dyn VerificationAlgorithm| {
            UnparsedPublicKey::new(kind, key).verify(message, signature).is_ok()
        };
        match (&self.material, algorithm) {
            (Material::Rsa { n, e }, "RS256") => rsa(n, e, &signature::RSA_PKCS1_2048_8192_SHA256),
            (Material::Rsa { n, e }, "RS384") => rsa(n, e, &signature::RSA_PKCS1_2048_8192_SHA384),
            (Material::Rsa { n, e }, "RS512") => rsa(n, e, &signature::RSA_PKCS1_2048_8192_SHA512),
            (Material::Rsa { n, e }, "PS256") => rsa(n, e, &signature::RSA_PSS_2048_8192_SHA256),
            (Material::Rsa { n, e }, "PS384") => rsa(n, e, &signature::RSA_PSS_2048_8192_SHA384),
            (Material::Rsa { n, e }, "PS512") => rsa(n, e, &signature::RSA_PSS_2048_8192_SHA512),
            (Material::P256(key), "ES256") => curve(key, &signature::ECDSA_P256_SHA256_FIXED),
            (Material::P384(key), "ES384") => curve(key, &signature::ECDSA_P384_SHA384_FIXED),
            (Material::Ed25519(key), "EdDSA") => curve(key, &signature::ED25519),
            _ => false,
        }
    }
}

pub fn read_keys(body: &[u8]) -> Option<Vec<Jwk>> {
    let body = serde_json::from_slice::<Value>(body).ok()?;
    Some(body["keys"].as_array()?.iter().filter_map(Jwk::read).collect())
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
}

fn header(token: &str) -> Option<Header> {
    serde_json::from_slice(&b64url_decode(token.split('.').next()?)?).ok()
}

/// 這個 token 用的公鑰在不在手上
pub fn has_key(token: &str, keys: &[Jwk]) -> bool {
    match header(token).and_then(|header| header.kid) {
        Some(kid) => keys.iter().any(|key| key.id.as_deref() == Some(&kid)),
        None => !keys.is_empty(),
    }
}

pub struct Expected<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub now: i64,
}

/// 驗證通過才回傳內容；失敗原因只寫日誌
pub fn verify(token: &str, keys: &[Jwk], expected: &Expected<'_>) -> Result<Value, &'static str> {
    let mut parts = token.split('.');
    let (Some(head), Some(body), Some(signature), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("ID token 的格式不正確");
    };
    let header = header(token).ok_or("ID token 的標頭不正確")?;
    let signature = b64url_decode(signature).ok_or("ID token 的簽章不正確")?;
    let message = &token.as_bytes()[..head.len() + 1 + body.len()];
    // 沒有寫明是哪一把時全部試一遍
    let mut candidates = keys.iter().filter(|key| header.kid.is_none() || key.id == header.kid);
    if !candidates.any(|key| key.verify(&header.alg, message, &signature)) {
        return Err("ID token 的簽章驗證不過");
    }

    let claims = b64url_decode(body).and_then(|body| serde_json::from_slice::<Value>(&body).ok());
    let claims = claims.ok_or("ID token 的內容不正確")?;
    if claims["iss"].as_str() != Some(expected.issuer) {
        return Err("ID token 的發行者不符");
    }
    let audience = match &claims["aud"] {
        Value::String(one) => vec![one.as_str()],
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !audience.contains(&expected.client_id) {
        return Err("ID token 不是發給 pgMote 的");
    }
    let authorized = claims["azp"].as_str();
    if authorized.map_or(audience.len() > 1, |party| party != expected.client_id) {
        return Err("ID token 是發給另一個用戶端的");
    }
    let time = |name: &str| claims[name].as_i64().or_else(|| claims[name].as_f64().map(|secs| secs as i64));
    if time("exp").ok_or("ID token 沒有期限")? + LEEWAY <= expected.now {
        return Err("ID token 已經過期");
    }
    if time("nbf").is_some_and(|start| start - LEEWAY > expected.now) {
        return Err("ID token 還沒生效");
    }
    let nonce = claims["nonce"].as_str().unwrap_or_default();
    if !bool::from(nonce.as_bytes().ct_eq(expected.nonce.as_bytes())) {
        return Err("ID token 不屬於這次登入");
    }
    Ok(claims)
}

/// 先找完全相同的名稱，沒有再把句點當成階層
fn claim<'a>(claims: &'a Value, name: &str) -> &'a Value {
    match &claims[name] {
        Value::Null => name.split('.').fold(claims, |value, part| &value[part]),
        value => value,
    }
}

pub struct Person {
    pub subject: String,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
}

pub fn person(
    claims: &Value,
    username_claim: &str,
    groups_claim: &str,
    allowed_domains: &[String],
) -> Result<Person, LoginProblem> {
    let text = |name: &str| claim(claims, name).as_str().map(str::trim).filter(|text| !text.is_empty());
    let subject = text("sub").filter(|subject| subject.len() <= 255).ok_or(LoginProblem::Invalid)?;
    if !allowed_domains.is_empty() {
        let verified = claims["email_verified"] == true || claims["email_verified"] == "true";
        let domain = text("email").and_then(|email| email.rsplit_once('@')).map(|(_, domain)| domain.to_lowercase());
        if !verified || !domain.is_some_and(|domain| allowed_domains.contains(&domain)) {
            return Err(LoginProblem::NotAllowed);
        }
    }
    let username = text(username_claim).or(text("email")).or(text("name")).unwrap_or(subject);
    let groups = match claim(claims, groups_claim) {
        _ if groups_claim.is_empty() => Vec::new(),
        Value::String(one) => vec![one.clone()],
        Value::Array(many) => many.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    Ok(Person {
        subject: subject.to_owned(),
        username: username.to_owned(),
        display_name: text("name").unwrap_or_default().to_owned(),
        groups,
    })
}
