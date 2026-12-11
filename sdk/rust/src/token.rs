//! 授权令牌：PASETO `v4.public`（Ed25519）验签与载荷解析。格式见 docs/INTEGRATION.md 第 5 节。
//!
//! 时间字段是 Unix 秒整数（不是 PASETO 建议的 ISO 8601 字符串），所以这里只验签，时间由 [`crate::license`] 判断。

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::entitlement::Entitlement;

/// 永久权益的到期时间：2100-01-01 00:00:00 UTC。
pub const LIFETIME_EXP: i64 = 4_102_444_800;

const HEADER: &str = "v4.public.";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("令牌格式不正确")]
    Malformed,
    #[error("找不到 kid 为 {0} 的公钥")]
    UnknownKey(String),
    #[error("令牌签名无效")]
    BadSignature,
    #[error("令牌载荷无法解析")]
    BadClaims,
}

/// 次数上限；`limit` 为 `None` 表示不限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub meter: String,
    pub window: String,
    pub limit: Option<i64>,
}

/// 令牌载荷（开发说明 §5.8，另含可选的 attrs、lim）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claims {
    pub iss: String,
    pub app: String,
    pub sub: String,
    pub fp: String,
    pub ent: Vec<Entitlement>,
    pub iat: i64,
    pub refresh_after: i64,
    pub exp: i64,
    pub grace_hours: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attrs: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lim: Vec<Limit>,
}

/// 产品公钥。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    pub kid: String,
    pub key: VerifyingKey,
}

impl PublicKey {
    /// 从后台「接入信息」里复制的 base64 公钥创建。
    pub fn from_base64(kid: &str, public_key: &str) -> Result<Self, TokenError> {
        let raw = STANDARD
            .decode(public_key.trim())
            .map_err(|_| TokenError::Malformed)?;
        let bytes: [u8; 32] = raw.try_into().map_err(|_| TokenError::Malformed)?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| TokenError::Malformed)?;
        Ok(Self {
            kid: kid.to_string(),
            key,
        })
    }
}

/// PASETO 的 PAE（Pre-Authentication Encoding）。
fn pae(pieces: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(pieces.len() as u64).to_le_bytes());
    for p in pieces {
        out.extend_from_slice(&((p.len() as u64) & (u64::MAX >> 1)).to_le_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// 拆出 v4.public 令牌的载荷（含签名）和 footer。
fn split(token: &str) -> Result<(Vec<u8>, Vec<u8>), TokenError> {
    let rest = token.strip_prefix(HEADER).ok_or(TokenError::Malformed)?;
    let mut parts = rest.split('.');
    let body = parts.next().ok_or(TokenError::Malformed)?;
    let footer = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err(TokenError::Malformed);
    }
    let body = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| TokenError::Malformed)?;
    let footer = URL_SAFE_NO_PAD
        .decode(footer)
        .map_err(|_| TokenError::Malformed)?;
    if body.len() < 64 {
        return Err(TokenError::Malformed);
    }
    Ok((body, footer))
}

/// 验证 v4.public 签名，成功时返回载荷（JSON 字节）。
pub fn verify_v4_public(
    key: &VerifyingKey,
    token: &str,
    implicit: &[u8],
) -> Result<Vec<u8>, TokenError> {
    let (body, footer) = split(token)?;
    let (m, sig) = body.split_at(body.len() - 64);
    let sig = Signature::from_slice(sig).map_err(|_| TokenError::Malformed)?;
    let m2 = pae(&[HEADER.as_bytes(), m, &footer, implicit]);
    key.verify_strict(&m2, &sig)
        .map_err(|_| TokenError::BadSignature)?;
    Ok(m.to_vec())
}

#[derive(Deserialize)]
struct Footer {
    kid: String,
}

/// 读出 footer 里的 kid。footer 未经验证，只用来挑选公钥。
pub fn kid(token: &str) -> Result<String, TokenError> {
    let (_, footer) = split(token)?;
    serde_json::from_slice::<Footer>(&footer)
        .map(|f| f.kid)
        .map_err(|_| TokenError::Malformed)
}

/// 按 kid 挑选公钥并验签，返回载荷。
pub fn verify(keys: &[PublicKey], token: &str) -> Result<Claims, TokenError> {
    let kid = kid(token)?;
    let key = keys
        .iter()
        .find(|k| k.kid == kid)
        .ok_or(TokenError::UnknownKey(kid))?;
    let payload = verify_v4_public(&key.key, token, b"")?;
    serde_json::from_slice(&payload).map_err(|_| TokenError::BadClaims)
}

/// 仅测试用：签发令牌，用来模拟服务端。
#[cfg(test)]
pub(crate) fn sign_for_test(key: &ed25519_dalek::SigningKey, kid: &str, claims: &Claims) -> String {
    use ed25519_dalek::Signer;
    let m = serde_json::to_vec(claims).unwrap();
    let footer = format!(r#"{{"kid":"{kid}"}}"#);
    let sig = key.sign(&pae(&[HEADER.as_bytes(), &m, footer.as_bytes(), b""]));
    let mut body = m;
    body.extend_from_slice(&sig.to_bytes());
    format!(
        "{HEADER}{}.{}",
        URL_SAFE_NO_PAD.encode(body),
        URL_SAFE_NO_PAD.encode(footer)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn hex_key(h: &str) -> VerifyingKey {
        let raw: [u8; 32] = hex::decode(h).unwrap().try_into().unwrap();
        VerifyingKey::from_bytes(&raw).unwrap()
    }

    /// PASETO 官方测试向量（v4.public）
    #[test]
    fn official_vectors() {
        let v: Value =
            serde_json::from_str(include_str!("../tests/data/paseto-v4-public.json")).unwrap();
        for t in v["tests"].as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            let key = hex_key(t["public-key"].as_str().unwrap());
            let implicit = t["implicit-assertion"].as_str().unwrap().as_bytes();
            let res = verify_v4_public(&key, t["token"].as_str().unwrap(), implicit);
            if t["expect-fail"].as_bool().unwrap() {
                assert!(res.is_err(), "{name} should fail");
            } else {
                assert_eq!(
                    String::from_utf8(res.unwrap()).unwrap(),
                    t["payload"].as_str().unwrap(),
                    "{name}"
                );
            }
        }
    }

    fn platform_vectors() -> Value {
        serde_json::from_str(include_str!("../../../testdata/vectors.json")).unwrap()
    }

    /// 与服务端共用的测试向量：服务端签发的令牌必须能验过，篡改过的必须失败
    #[test]
    fn platform_token_vector() {
        let v = platform_vectors();
        let keys =
            [PublicKey::from_base64("k1", v["key"]["public_key"].as_str().unwrap()).unwrap()];
        let claims = verify(&keys, v["token"]["token"].as_str().unwrap()).unwrap();
        let want: Claims = serde_json::from_value(v["token"]["claims"].clone()).unwrap();
        assert_eq!(claims, want);
        assert_eq!(claims.exp, 1797504800);
        assert_eq!(
            verify(&keys, v["token"]["tampered_token"].as_str().unwrap()),
            Err(TokenError::BadSignature)
        );
    }

    #[test]
    fn unknown_kid_and_garbage() {
        let v = platform_vectors();
        let k2 = [PublicKey::from_base64("k2", v["key"]["public_key"].as_str().unwrap()).unwrap()];
        assert_eq!(
            verify(&k2, v["token"]["token"].as_str().unwrap()),
            Err(TokenError::UnknownKey("k1".into()))
        );
        for bad in [
            "",
            "v4.local.abc",
            "v4.public.",
            "v4.public.abc.def.ghi",
            "v2.public.xx",
        ] {
            assert!(verify(&k2, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn footer_swap_breaks_signature() {
        let v = platform_vectors();
        let key = PublicKey::from_base64("k1", v["key"]["public_key"].as_str().unwrap()).unwrap();
        let token = v["token"]["token"].as_str().unwrap();
        let swapped = format!(
            "{}.{}",
            token.rsplit_once('.').unwrap().0,
            URL_SAFE_NO_PAD.encode(r#"{"kid":"k1","x":1}"#)
        );
        assert_eq!(
            verify_v4_public(&key.key, &swapped, b""),
            Err(TokenError::BadSignature)
        );
    }
}
