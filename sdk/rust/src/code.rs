//! 激活码格式：`PREFIX-XXXX-XXXX-XXXX-XXXX`，算法说明见服务端 `server/internal/code/code.go`。

use sha2::{Digest, Sha256};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RANDOM_LEN: usize = 15;
const BODY_LEN: usize = RANDOM_LEN + 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    #[error("激活码格式不正确")]
    Format,
    #[error("激活码有误，请检查是否输错")]
    Checksum,
}

/// 把用户输入整理成标准格式并做本地校验。容忍小写、空格、缺少分隔符，并把 O→0、I/L→1。
pub fn normalize(input: &str) -> Result<String, CodeError> {
    let mut s = String::with_capacity(input.len());
    for c in input.chars().flat_map(char::to_uppercase) {
        match c {
            '-' | ' ' | '\t' => {}
            'O' => s.push('0'),
            'I' | 'L' => s.push('1'),
            '0'..='9' | 'A'..='Z' => s.push(c),
            _ => return Err(CodeError::Format),
        }
    }
    if s.len() < BODY_LEN + 2 || s.len() > BODY_LEN + 6 {
        return Err(CodeError::Format);
    }
    let (prefix, body) = s.split_at(s.len() - BODY_LEN);
    if !body.bytes().all(|b| ALPHABET.contains(&b)) {
        return Err(CodeError::Format);
    }
    if checksum(prefix, &body[..RANDOM_LEN]) != body.as_bytes()[RANDOM_LEN] {
        return Err(CodeError::Checksum);
    }
    Ok(format(prefix, body))
}

/// 输入框实时格式化：自动转大写并插入分隔符，不做校验。
pub fn format_as_typed(input: &str) -> String {
    let clean: String = input
        .chars()
        .flat_map(char::to_uppercase)
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if clean.len() <= BODY_LEN {
        return group(&clean);
    }
    let (prefix, body) = clean.split_at(clean.len() - BODY_LEN);
    format(prefix, body)
}

fn checksum(prefix: &str, random: &str) -> u8 {
    let digest = Sha256::new()
        .chain_update(prefix.as_bytes())
        .chain_update(b"-")
        .chain_update(random.as_bytes())
        .finalize();
    ALPHABET[(digest[0] & 31) as usize]
}

fn format(prefix: &str, body: &str) -> String {
    format!("{prefix}-{}", group(body))
}

fn group(s: &str) -> String {
    s.as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    // 与服务端 internal/code/code_test.go 共用的测试向量
    const VECTOR_VALID: &str = "DY30-7KQ4-M2XH-9TBC-W6P3";
    const VECTOR_TYPO: &str = "DY30-7KQ4-M2XH-9TBC-W6PA";

    #[test]
    fn shared_vector() {
        assert_eq!(normalize("dy30 7kq4m2xh9tbcw6p3").unwrap(), VECTOR_VALID);
        assert_eq!(normalize(VECTOR_TYPO), Err(CodeError::Checksum));
    }

    // 与服务端共用的测试向量文件 testdata/vectors.json
    #[test]
    fn shared_vector_file() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../../testdata/vectors.json")).unwrap();
        let c = &v["code"];
        let valid = c["valid"].as_str().unwrap();
        assert_eq!(normalize(valid).unwrap(), valid);
        assert_eq!(
            normalize(c["checksum_error"].as_str().unwrap()),
            Err(CodeError::Checksum)
        );
        for case in c["normalize"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            assert_eq!(
                normalize(input).unwrap(),
                case["output"].as_str().unwrap(),
                "{input}"
            );
        }
        for s in c["format_error"].as_array().unwrap() {
            assert_eq!(
                normalize(s.as_str().unwrap()),
                Err(CodeError::Format),
                "{s}"
            );
        }
    }

    #[test]
    fn confusable_letters() {
        // 用户把 0 看成 O 也能通过
        assert_eq!(normalize("DY3O-7KQ4-M2XH-9TBC-W6P3").unwrap(), VECTOR_VALID);
    }

    #[test]
    fn rejects_garbage() {
        for s in ["", "abc", "抖音码", "DY30-UUUU-UUUU-UUUU-UUUU"] {
            assert!(normalize(s).is_err(), "{s}");
        }
    }

    #[test]
    fn formats_while_typing() {
        assert_eq!(format_as_typed("7kq4m"), "7KQ4-M");
        assert_eq!(format_as_typed("dy307kq4m2xh9tbcw6p3"), VECTOR_VALID);
    }
}
