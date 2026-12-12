//! 命令行示例：演示用 SDK 完成激活、离线校验、续期、会员状态、入口与公告等配置、帮助教程、用户反馈、解绑。
//!
//! 环境变量（都可以从后台「接入信息」里复制）：
//!   LP_API          接口地址，如 https://license.example.com/api/client/v1
//!   LP_APP_KEY      app_key
//!   LP_FP_SALT      fingerprint_salt
//!   LP_PUBLIC_KEY   内置公钥，格式 kid:base64，如 k1:FodeWf3f...
//!   LP_DATA_DIR     （可选）本地状态保存目录
//!   LP_STORAGE      （可选）file = 只用加密文件，不用系统钥匙串
//!   LP_TIME_OFFSET  （可选）把客户端时钟拨动若干秒，用来演示离线宽限和防时钟回拨
//!
//! 用法：cargo run --example license-cli -- <命令>
//!   fingerprint | activate <激活码> [--dry-run] | trial | check | refresh | status | config [locale] [channel] | unbind
//!   help [locale] | feedback <类型> <内容> [联系方式] | feedback-view <id> <secret>
//!   event <计数器> [维度=值 ...]（本地累计一次并立即上报）

use std::time::{SystemTime, UNIX_EPOCH};

use license_sdk::storage::{default_storage, FileStorage};
use license_sdk::{Blocked, Client, Counter, DeviceInfo, Error, LicenseState, NewFeedback};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        eprintln!("缺少环境变量 {name}");
        std::process::exit(2)
    })
}

fn fmt_time(ts: i64) -> String {
    // 只用标准库：按北京时间显示日期和时间
    let t = ts + 8 * 3600;
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60
    )
}

// Howard Hinnant 的 days → 公历日期算法
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn build() -> Result<Client, Error> {
    let (kid, key) = env("LP_PUBLIC_KEY")
        .split_once(':')
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or_else(|| {
            eprintln!("LP_PUBLIC_KEY 格式应为 kid:base64");
            std::process::exit(2)
        });
    let app_key = env("LP_APP_KEY");
    let salt = env("LP_FP_SALT");
    let offset: i64 = std::env::var("LP_TIME_OFFSET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let dir = std::env::var("LP_DATA_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    let secret = format!("{app_key}:{salt}");
    let storage: Box<dyn license_sdk::storage::Storage> =
        if std::env::var("LP_STORAGE").as_deref() == Ok("file") {
            let dir = dir.clone().unwrap_or_else(std::env::temp_dir);
            Box::new(FileStorage::new(dir.join("license.bin"), &secret))
        } else {
            default_storage(&app_key, &secret, dir)
        };
    Client::builder(&env("LP_API"), &app_key)
        .fingerprint_salt(&salt)
        .config_caps(&["placements", "qrcode", "copy", "notices", "platforms"])
        .app_version("0.3.0")
        .public_key(&kid, &key)
        .storage(storage)
        .clock(move || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64
                + offset
        })
        .build()
}

fn print_state(c: &Client) {
    let now = c.now();
    match c.license() {
        LicenseState::NotActivated => println!("本地授权：未激活"),
        LicenseState::NeedsOnline(b) => println!(
            "本地授权：需要联网续期（{}）",
            match b {
                Blocked::OfflineGraceExpired => "超过 72 小时离线宽限",
                Blocked::ClockRollback => "检测到时钟被调回",
                Blocked::UnknownKey => "令牌使用了新的公钥",
            }
        ),
        LicenseState::Active(l) => {
            println!(
                "本地授权：有效（离线可用到 {}，建议续期时间 {}）",
                fmt_time(l.offline_until),
                fmt_time(l.claims.refresh_after)
            );
            for e in &l.claims.ent {
                println!("  分类 {:<8} 到期 {}", e.scope, fmt_time(e.exp));
            }
            for scope in ["douyin", "weibo", "xhs"] {
                println!(
                    "  能否使用 {scope:<8} {}",
                    if l.allows(scope, now) { "✓" } else { "✗" }
                );
            }
        }
    }
}

fn fail(e: Error) -> ! {
    match &e {
        Error::Api(a) => eprintln!("失败：{}（{}） detail={}", a.code, a.message, a.detail),
        _ => eprintln!("失败：{e}"),
    }
    if e.is_license_lost() {
        eprintln!("（授权已被服务端收回，本地令牌已清除）");
    } else if e.is_transient() {
        eprintln!("（暂时性问题：本地授权保留，可继续离线使用）");
    }
    std::process::exit(1)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let client = build().unwrap_or_else(|e| fail(e));
    let device = DeviceInfo::current("0.3.0");
    match args.first().map(String::as_str) {
        Some("fingerprint") => println!(
            "设备指纹：{}\n设备名：{}，系统：{}",
            client.fingerprint(),
            device.name,
            device.os
        ),
        Some("activate") => {
            let code = args.get(1).unwrap_or_else(|| fail(Error::NotActivated));
            let dry = args.iter().any(|a| a == "--dry-run");
            let r = client
                .activate(code, &device, dry)
                .await
                .unwrap_or_else(|e| fail(e));
            println!(
                "{}：套餐「{}」，渠道 {:?}",
                if dry { "预览" } else { "激活成功" },
                r.plan.name,
                r.channel
            );
            for e in &r.entitlements {
                println!("  分类 {:<8} 到期 {}", e.scope, fmt_time(e.expires_at));
            }
            println!(
                "  换绑次数 {}/{}（每 {} 天）",
                r.rebind.used, r.rebind.limit, r.rebind.period_days
            );
            if !dry {
                print_state(&client);
            }
        }
        Some("trial") => {
            let r = client.trial(&device).await.unwrap_or_else(|e| fail(e));
            println!("试用已开始：套餐「{}」", r.plan.name);
            print_state(&client);
        }
        Some("check") => print_state(&client),
        Some("refresh") => {
            client
                .refresh(Some("0.3.0"))
                .await
                .unwrap_or_else(|e| fail(e));
            println!("续期成功");
            print_state(&client);
        }
        Some("status") => {
            let s = client.status().await.unwrap_or_else(|e| fail(e));
            println!(
                "设备 {}（{}），首次激活 {}",
                s.device.name,
                s.device.id,
                s.device
                    .first_activated_at
                    .map(fmt_time)
                    .unwrap_or_default()
            );
            println!(
                "渠道 {:?}，换绑 {}/{}",
                s.channel, s.rebind.used, s.rebind.limit
            );
            for a in &s.activations {
                println!(
                    "  {} {} {} 天 {} [{}]",
                    a.code.as_deref().unwrap_or("试用"),
                    a.plan_name,
                    a.added_days.map(|d| d.to_string()).unwrap_or("永久".into()),
                    fmt_time(a.activated_at),
                    a.status
                );
            }
        }
        Some("config") => {
            let locale = args.get(1).map(String::as_str).unwrap_or("zh-CN");
            let channel = args.get(2).map(String::as_str).unwrap_or("");
            let cfg = client
                .config(locale, channel)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("配置已验签（kid {}，缓存 {} 秒）", cfg.kid, cfg.ttl);
            for l in &cfg.links {
                let target = match l.action.as_str() {
                    "open_url" => l.url.clone().unwrap_or_default(),
                    _ => {
                        let q = l.qrcode.clone().unwrap_or_default();
                        format!(
                            "{}：{} 二维码 {}",
                            q.copy_label.unwrap_or_default(),
                            q.copy_text.unwrap_or_default(),
                            q.image.map(|i| i.url).unwrap_or_default()
                        )
                    }
                };
                println!(
                    "  [{}] {} {} {} 位置 {:?} → {}",
                    l.kind,
                    l.scope.as_deref().unwrap_or("通用"),
                    l.label.as_deref().unwrap_or(""),
                    l.action,
                    l.placements,
                    target
                );
            }
            if let Some(u) = &cfg.update {
                println!(
                    "  更新：最新 {}，最低支持 {}，提示方式 {}",
                    u.latest,
                    u.min_supported,
                    u.mode.as_deref().unwrap_or("-")
                );
            }
            for n in &cfg.notices {
                println!("  公告 [{}] {}：{}", n.level, n.title, n.content);
            }
            for p in &cfg.platforms {
                println!(
                    "  平台 {} {}：{}",
                    p.scope,
                    p.status,
                    p.message.as_deref().unwrap_or("")
                );
            }
            if let Some(a) = &cfg.agreement {
                println!("  协议 第 {} 版：{}", a.version, a.title);
            }
        }
        Some("help") => {
            let locale = args.get(1).map(String::as_str).unwrap_or("zh-CN");
            let h = client.help(locale).await.unwrap_or_else(|e| fail(e));
            println!("帮助已验签：第 {} 版，{} 个分组", h.version, h.groups.len());
            for g in &h.groups {
                println!("  {}（{}）", g.title, g.id);
                for (i, s) in g.steps.iter().enumerate() {
                    println!(
                        "    第 {} 步 {}{}",
                        i + 1,
                        s.title,
                        s.image
                            .as_ref()
                            .map(|im| format!(
                                " [图 {}×{} sha256 {}…]",
                                im.width,
                                im.height,
                                &im.sha256[..12]
                            ))
                            .unwrap_or_default()
                    );
                }
            }
        }
        Some("feedback") => {
            let (Some(category), Some(content)) = (args.get(1), args.get(2)) else {
                eprintln!("用法：feedback <parse_fail|download_fail|suggestion|license|other> <内容> [联系方式]");
                std::process::exit(2)
            };
            let t = client
                .submit_feedback(&NewFeedback {
                    category: category.clone(),
                    content: content.clone(),
                    contact: args.get(3).cloned(),
                    context: None,
                    app_version: "0.3.0".into(),
                })
                .await
                .unwrap_or_else(|e| fail(e));
            println!("反馈已提交\nid：{}\nsecret：{}", t.id, t.secret);
        }
        Some("feedback-view") => {
            let (Some(id), Some(secret)) = (args.get(1), args.get(2)) else {
                eprintln!("用法：feedback-view <id> <secret>");
                std::process::exit(2)
            };
            let v = client
                .feedback(id, secret)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("状态：{}（{}）", v.status, v.content);
            for r in &v.replies {
                println!("  回复 {}：{}", fmt_time(r.created_at), r.content);
            }
        }
        Some("event") => {
            let Some(name) = args.get(1) else {
                eprintln!("用法：event <计数器> [维度=值 ...]");
                std::process::exit(2)
            };
            let mut c = Counter::new(name, 1);
            for kv in &args[2..] {
                if let Some((k, v)) = kv.split_once('=') {
                    c = c.dim(k, v);
                }
            }
            client.track(c).unwrap_or_else(|e| fail(e));
            let n = client.flush_events().await.unwrap_or_else(|e| fail(e));
            println!("统计已上报 {n} 条（{}）", client.stats_day());
        }
        Some("unbind") => {
            let r = client.unbind().await.unwrap_or_else(|e| fail(e));
            println!(
                "已解绑，释放 {} 张码；换绑次数 {}/{}",
                r.released_codes, r.rebind.used, r.rebind.limit
            );
            print_state(&client);
        }
        _ => {
            eprintln!("用法：license-cli fingerprint | activate <激活码> [--dry-run] | trial | check | refresh | status | config [locale] [channel] | unbind | help [locale] | feedback <类型> <内容> [联系方式] | feedback-view <id> <secret> | event <计数器> [维度=值 ...]");
            std::process::exit(2)
        }
    }
}
