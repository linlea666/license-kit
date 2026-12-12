//! 通用激活码平台的客户端 SDK。任何接入激活码平台的 Rust 软件都可以直接使用。
//!
//! ```no_run
//! # async fn demo() -> Result<(), license_sdk::Error> {
//! use license_sdk::{Client, DeviceInfo, LicenseState};
//! let client = Client::new(
//!     "https://license.example.com/api/client/v1",
//!     "ak_xxx",            // 后台「接入信息」里的 app_key
//!     "fs_xxx",            // fingerprint_salt
//!     &[("k1", "base64 公钥")],
//! )?;
//! if !client.allows("douyin") {
//!     client.activate("DY30-7KQ4-M2XH-9TBC-W6P3", &DeviceInfo::current("0.3.0"), false).await?;
//! }
//! # Ok(()) }
//! ```
//!
//! - [`code`]：激活码格式整理与本地预校验（与服务端 `server/internal/code` 同一算法）
//! - [`entitlement`]：根据权益列表判断某个分类是否可用（`all` 覆盖全部分类）
//! - [`token`]：授权令牌（PASETO v4.public）验签
//! - [`license`]：离线判断：离线宽限、防时钟回拨
//! - [`client`]：联网激活、续期、解绑、会员状态、入口与公告等配置、帮助教程、用户反馈，以及本地状态保存
//! - [`fingerprint`]：机器指纹
//! - [`storage`]：系统钥匙串 + 加密文件

pub mod client;
pub mod code;
pub mod entitlement;
mod error;
pub mod fingerprint;
pub mod jcs;
pub mod license;
pub mod storage;
pub mod token;

pub use client::{
    Activation, Agreement, Client, ClientBuilder, Counter, DeviceInfo, FeedbackContext,
    FeedbackReply, FeedbackTicket, FeedbackView, HelpContent, HelpGroup, HelpStep, Image, Link,
    NewFeedback, Notice, NoticeEntry, PlatformStatus, QrCode, RemoteConfig, Status, UnbindResult,
    Update,
};
pub use entitlement::{Entitlement, Entitlements};
pub use error::{ApiError, Error};
pub use license::{Blocked, License, LicenseState};
