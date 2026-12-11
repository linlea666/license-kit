//! 配置签名验证：RFC 8785（JCS）规范化 + Ed25519。见 docs/INTEGRATION.md 第 7 节。
//!
//! 平台下发的配置只含对象、数组、字符串、整数、布尔和 null，这里不支持小数。

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::Signature;
use serde_json::Value;

use crate::token::PublicKey;

/// 按 RFC 8785 输出规范化 JSON。遇到小数返回 `None`。
pub fn canonicalize(v: &Value) -> Option<String> {
    let mut out = String::new();
    write(&mut out, v)?;
    Some(out)
}

fn write(out: &mut String, v: &Value) -> Option<()> {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            // 只接受整数；小数返回 None
            let s = match n.as_i64() {
                Some(i) => i.to_string(),
                None => n.as_u64()?.to_string(),
            };
            out.push_str(&s);
        }
        Value::String(s) => write_str(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, e) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(out, e)?;
            }
            out.push(']');
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            // JCS 要求按 UTF-16 码元排序
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(out, k);
                out.push(':');
                write(out, &m[*k])?;
            }
            out.push('}');
        }
    }
    Some(())
}

/// 只转义 `"`、`\` 和 0x00–0x1F；其余字符原样输出（与 ECMAScript JSON.stringify 一致）。
fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 验证 `/config` 返回的 data：去掉 signature 后规范化，用 kid 对应的公钥验签。
pub fn verify_config(keys: &[PublicKey], data: &Value) -> bool {
    let Some(obj) = data.as_object() else {
        return false;
    };
    let (Some(sig), Some(kid)) = (
        obj.get("signature").and_then(Value::as_str),
        obj.get("kid").and_then(Value::as_str),
    ) else {
        return false;
    };
    let Some(key) = keys.iter().find(|k| k.kid == kid) else {
        return false;
    };
    let mut body = obj.clone();
    body.remove("signature");
    let Some(canon) = canonicalize(&Value::Object(body)) else {
        return false;
    };
    let Ok(raw) = URL_SAFE_NO_PAD.decode(sig) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(&raw) else {
        return false;
    };
    key.key.verify_strict(canon.as_bytes(), &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../testdata/vectors.json")).unwrap()
    }

    #[test]
    fn platform_config_vector() {
        let v = vectors();
        let key = PublicKey::from_base64("k1", v["key"]["public_key"].as_str().unwrap()).unwrap();
        let mut data = v["config"]["data"].clone();
        let mut body = data.as_object().unwrap().clone();
        body.remove("signature");
        assert_eq!(
            canonicalize(&Value::Object(body)).unwrap(),
            v["config"]["canonical"].as_str().unwrap()
        );
        assert!(verify_config(std::slice::from_ref(&key), &data));
        data["ttl"] = Value::from(60);
        assert!(!verify_config(&[key], &data), "tampered config verified");
    }

    #[test]
    fn help_vector() {
        let v = vectors();
        let key = PublicKey::from_base64("k1", v["key"]["public_key"].as_str().unwrap()).unwrap();
        let mut data = v["help"]["data"].clone();
        let mut body = data.as_object().unwrap().clone();
        body.remove("signature");
        assert_eq!(
            canonicalize(&Value::Object(body)).unwrap(),
            v["help"]["canonical"].as_str().unwrap()
        );
        assert!(verify_config(std::slice::from_ref(&key), &data));
        data["groups"][0]["steps"][0]["image"]["url"] =
            Value::from("https://evil.example.com/x.png");
        assert!(!verify_config(&[key], &data), "tampered help verified");
    }

    // RFC 8785 第 3.2.2、3.2.3 节的示例
    #[test]
    fn rfc8785_examples() {
        let s: Value =
            serde_json::from_str(r#"{"s":"\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/"}"#)
                .unwrap();
        assert_eq!(
            canonicalize(&s).unwrap(),
            "{\"s\":\"\u{20ac}$\\u000f\\nA'B\\\"\\\\\\\\\\\"/\"}"
        );
        let keys: Value = serde_json::from_str(
            r#"{"\u20ac":1,"\r":2,"\ufb33":3,"1":4,"\ud83d\ude00":5,"\u0080":6,"\u00f6":7}"#,
        )
        .unwrap();
        let order: Vec<i64> = {
            let c = canonicalize(&keys).unwrap();
            let v: serde_json::Map<String, Value> = serde_json::from_str(&c).unwrap();
            // serde_json 的 Map 会重新排序，所以直接从字符串里按出现顺序取值
            let _ = v;
            c.split(':')
                .skip(1)
                .map(|p| p.split([',', '}']).next().unwrap().parse().unwrap())
                .collect()
        };
        assert_eq!(order, vec![2, 4, 6, 7, 1, 5, 3]);
        assert!(canonicalize(&serde_json::json!({"x": 1.5})).is_none());
    }
}
