# license-sdk（Rust）

激活码授权平台的 Rust 客户端 SDK。完整的接口约定和判断规则见 [docs/INTEGRATION.md](../../docs/INTEGRATION.md)。

## 引用

```toml
[dependencies]
license-sdk = { git = "https://github.com/linlea666/license-kit" }
```

## 最小示例

```rust
use std::sync::Arc;
use license_sdk::{Client, DeviceInfo, LicenseState};

let client = Arc::new(Client::new(
    "https://license.example.com/api/client/v1",
    "ak_xxx",                 // 后台「接入信息」：app_key
    "fs_xxx",                 // 后台「接入信息」：fingerprint_salt
    &[("k1", "base64 公钥")], // 后台「接入信息」：公钥，内置作为兜底
)?);

// 启动时：离线判断（不联网）
match client.license() {
    LicenseState::Active(l) => println!("抖音可用：{}", l.allows("douyin", client.now())),
    LicenseState::NeedsOnline(reason) => println!("需要联网续期：{reason:?}"),
    LicenseState::NotActivated => println!("未激活"),
}

// 激活（dry_run = true 只预览，不消耗激活码）
client.activate("DY30-7KQ4-M2XH-9TBC-W6P3", &DeviceInfo::current("0.3.0"), false).await?;

// 后台自动续期：到 refresh_after 就续期，失败 10 分钟后重试
client.spawn_auto_refresh(Some("0.3.0".into()));

// 功能开关：某个分类此刻能否使用（all 覆盖全部分类）
if client.allows("douyin") { /* ... */ }
```

## SDK 帮你做了什么

| 职责 | 说明 |
|---|---|
| 机器指纹 | macOS 用 IOPlatformUUID；Windows 用 MachineGuid、SMBIOS UUID、系统盘卷序列号，三项中两项一致就视为同一台设备；Linux 用 machine-id。加上产品盐后做 SHA-256，原始标识不出本机 |
| 令牌存储 | 系统钥匙串（macOS Keychain、Windows 凭据管理器）加一份 ChaCha20-Poly1305 加密的本地文件。钥匙串不可用时只用文件 |
| 离线校验 | PASETO v4.public 验签（已通过 PASETO 官方测试向量），核对 app_key 和本机指纹 |
| 离线宽限 | 最近一次续期后 72 小时（以令牌的 `grace_hours` 为准）内可以离线使用 |
| 防时钟回拨 | 记录见过的最新服务器时间；本机时间比它早 5 分钟以上，就要求联网 |
| 密钥轮换 | 遇到不认识的 kid 时自动拉取 `/keys` |
| 时钟校正 | 本机时钟不准、服务端返回 `replay` 时，按服务器时间校正后自动重试一次 |
| 错误处理 | `Error::is_license_lost()`：授权已被收回，本地令牌会被自动清除。`Error::is_transient()`：网络或服务端的暂时性问题，本地令牌保留 |
| 入口与公告等配置 | `config()` 只返回验签通过的配置；`ttl` 内直接用缓存，拉取失败时退回上一份缓存。用 `config_caps()`、`app_version()` 声明能力和版本后，拿到入口位置、二维码、公告、平台维护状态、协议版本；`refresh_config()` 忽略缓存重新拉取 |
| 帮助教程 | `help()` 验签、缓存规则同上；图片由软件自己下载并校验 sha256 |
| 用户反馈 | `submit_feedback()` 自动带上指纹、令牌和系统版本，返回 id 和 secret；`feedback(id, secret)` 查看回复 |
| 使用统计 | `track(Counter)` 本地按天累计（不联网），`flush_events()` 上报并在离线时保留、超过 30 天丢弃；自动带上指纹、令牌、版本和系统 |
| 软件更新 | 不在 SDK 里：Tauri 软件用 `tauri-plugin-updater` 直接请求平台的 `/update/...`，见接入文档 4.11 |

## 命令行示例

`examples/license-cli.rs` 演示了全部流程：

```bash
export LP_API=http://127.0.0.1:8080/api/client/v1 LP_APP_KEY=ak_xxx LP_FP_SALT=fs_xxx LP_PUBLIC_KEY=k1:base64
cargo run --example license-cli -- activate DY30-XXXX-XXXX-XXXX-XXXX
cargo run --example license-cli -- check                       # 离线判断
LP_TIME_OFFSET=262800 cargo run --example license-cli -- check  # 模拟离线 73 小时
cargo run --example license-cli -- refresh | status | config zh-CN taobao_a | unbind
cargo run --example license-cli -- help                        # 帮助教程
cargo run --example license-cli -- feedback suggestion "希望支持快手" "微信 abc"
cargo run --example license-cli -- feedback-view fb_xxx <secret>
```

## 测试

```bash
cargo test
```

测试覆盖以下内容：
- 激活码校验位；
- PASETO 官方向量，以及和服务端共用的令牌、配置签名向量（`testdata/vectors.json`）；
- 令牌被篡改、属于别的设备、属于别的产品；
- 离线宽限、时钟回拨、密钥轮换、换硬盘后指纹不变、重启后状态保留。

CI 会在 Linux、macOS、Windows 上分别运行，包括在真实系统上读取机器标识。
