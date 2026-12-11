use serde_json::Value;

use crate::code::CodeError;
use crate::fingerprint::FingerprintError;
use crate::storage::StorageError;
use crate::token::TokenError;

/// 服务端返回的业务错误。`code` 是稳定的英文常量（docs/INTEGRATION.md 第 8 节），`message` 只用于调试。
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub detail: Value,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{} ({})", .0.code, .0.message)]
    Api(ApiError),
    #[error("网络错误：{0}")]
    Network(String),
    #[error("服务端返回了无法识别的内容：{0}")]
    Protocol(String),
    #[error(transparent)]
    Code(#[from] CodeError),
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Fingerprint(#[from] FingerprintError),
    #[error("尚未激活")]
    NotActivated,
}

impl Error {
    /// 服务端错误码；不是服务端业务错误时为 `None`。
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Api(e) => Some(&e.code),
            _ => None,
        }
    }

    /// 授权已被服务端收回（令牌无效、设备不符、被作废或冻结），本地令牌会被清除。
    pub fn is_license_lost(&self) -> bool {
        matches!(
            self.code(),
            Some("token_invalid" | "device_mismatch" | "revoked")
        )
    }

    /// 暂时性问题（网络、限流、维护中、服务器错误）：保留本地令牌，按离线规则继续使用，稍后重试。
    pub fn is_transient(&self) -> bool {
        match self {
            Error::Network(_) => true,
            Error::Api(e) => {
                matches!(
                    e.code.as_str(),
                    "rate_limited" | "replay" | "app_disabled" | "internal"
                ) || e.status >= 500
            }
            _ => false,
        }
    }

    pub(crate) fn detail_i64(&self, key: &str) -> Option<i64> {
        match self {
            Error::Api(e) => e.detail.get(key).and_then(Value::as_i64),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Network(e.to_string())
    }
}
