//! 联网调用与本地状态管理。接口约定见 docs/INTEGRATION.md 第 4 节。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{ApiError, Error};
use crate::fingerprint::{self, FingerprintRecord};
use crate::jcs;
use crate::license::{self, Blocked, LicenseState};
use crate::storage::{self, Storage};
use crate::token::{self, PublicKey, TokenError};

/// 激活、试用时上报的设备信息。指纹由 SDK 自己计算，不需要填。
#[derive(Debug, Clone, Default, Serialize)]
pub struct DeviceInfo {
    pub name: String,
    pub os: String,
    pub app_version: String,
}

impl DeviceInfo {
    /// 读取本机的设备名和系统版本。
    pub fn current(app_version: &str) -> Self {
        Self {
            name: fingerprint::device_name(),
            os: fingerprint::os_version(),
            app_version: app_version.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EntitlementView {
    pub scope: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Plan {
    pub name: String,
    pub scopes: Vec<String>,
    pub duration_days: i64,
    pub duration_sec: Option<i64>,
    pub lifetime: bool,
    #[serde(default)]
    pub attrs: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Rebind {
    pub used: i32,
    pub limit: i32,
    pub period_days: i32,
}

/// `/activate`、`/trial` 的结果。`dry_run` 时没有 token 和 device_id。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Activation {
    #[serde(default)]
    pub token: Option<String>,
    pub entitlements: Vec<EntitlementView>,
    #[serde(default)]
    pub device_id: Option<String>,
    pub plan: Plan,
    #[serde(default)]
    pub rebind: Rebind,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UnbindResult {
    pub released_codes: i64,
    pub rebind: Rebind,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StatusDevice {
    pub id: String,
    pub name: String,
    pub os: String,
    pub status: String,
    pub first_seen_at: i64,
    pub first_activated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ActivationRecord {
    /// 打码后的激活码；试用为 None
    pub code: Option<String>,
    pub source: String,
    pub plan_name: String,
    pub activated_at: i64,
    pub added_days: Option<i64>,
    pub added_sec: Option<i64>,
    pub lifetime: bool,
    pub status: String,
}

/// `/status`：会员中心展示用。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Status {
    pub entitlements: Vec<EntitlementView>,
    pub device: StatusDevice,
    pub rebind: Rebind,
    pub activations: Vec<ActivationRecord>,
    pub channel: Option<String>,
    pub attrs: Option<Value>,
    pub limits: Option<Value>,
    pub server_time: i64,
}

/// 平台下发的图片。下载后必须校验 sha256，不一致就不显示（地址和 sha256 都在签名范围内）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Image {
    pub url: String,
    pub width: i64,
    pub height: i64,
    pub sha256: String,
}

/// 入口点击后弹窗的内容（`action` 为 `qrcode` 或 `copy` 时）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct QrCode {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub image: Option<Image>,
    /// 可复制的文字，如微信号
    #[serde(default)]
    pub copy_text: Option<String>,
    /// 可复制文字的名称，如「微信号」
    #[serde(default)]
    pub copy_label: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

fn open_url() -> String {
    "open_url".into()
}

/// 一个入口（按钮）。`kind`、`action`、`placements` 都是字符串：遇到不认识的取值时忽略这个入口即可，不要报错。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Link {
    /// 用途：purchase、renew、support、faq、agent、community、website、tutorial、terms、privacy，或后台自定义的类型
    pub kind: String,
    #[serde(default)]
    pub scope: Option<String>,
    /// `action` 为 `open_url` 时有值
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// 显示位置：user_center、help、activation、sidebar、about……为空表示只供业务逻辑使用
    #[serde(default)]
    pub placements: Vec<String>,
    /// 同一位置内的排序，小的在前
    #[serde(default)]
    pub sort: i64,
    /// open_url（系统浏览器打开 url）、qrcode（弹窗显示二维码）、copy（复制 qrcode.copy_text）
    #[serde(default = "open_url")]
    pub action: String,
    #[serde(default)]
    pub qrcode: Option<QrCode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Update {
    pub latest: String,
    pub min_supported: String,
    #[serde(default)]
    pub url: String,
    /// silent / prompt / forced；用了版本发布的产品才有
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NoticeEntry {
    pub label: String,
    pub action: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// 公告。客户端按 `id` 记住「已关闭」「已弹过」。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Notice {
    pub id: String,
    /// info / warning / critical
    pub level: String,
    pub title: String,
    pub content: String,
    /// banner（通知条）/ modal（启动弹窗，每个 id 只弹一次）
    pub placement: String,
    #[serde(default)]
    pub dismissible: bool,
    #[serde(default)]
    pub starts_at: Option<i64>,
    #[serde(default)]
    pub ends_at: Option<i64>,
    /// 版本范围，如 ">=0.1.0 <0.2.0"；服务端已按请求里的 app_version 过滤过
    #[serde(default)]
    pub versions: Option<String>,
    #[serde(default)]
    pub entry: Option<NoticeEntry>,
}

impl Notice {
    /// 此刻是否应该显示（配置有缓存，所以要自己看开始和结束时间）。
    pub fn active_at(&self, now: i64) -> bool {
        self.starts_at.map_or(true, |t| t <= now) && self.ends_at.map_or(true, |t| now < t)
    }
}

/// 某个平台（分类）的维护状态。不在列表里的平台都是正常的。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlatformStatus {
    pub scope: String,
    /// degraded（可能不稳定，只提示）/ maintenance（维护中，不要发起解析）
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    /// 预计恢复时间，只用于显示
    #[serde(default)]
    pub until: Option<i64>,
}

/// 用户协议。`version` 比本机记录的大时，弹出同意窗口。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Agreement {
    pub version: i64,
    pub title: String,
    pub summary: String,
}

/// `/config`：已验签的入口、更新提示、公告、平台维护状态和协议版本。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RemoteConfig {
    pub links: Vec<Link>,
    pub ttl: i64,
    pub iat: i64,
    pub kid: String,
    #[serde(default)]
    pub update: Option<Update>,
    /// 需要在 `config_caps` 里声明 notices
    #[serde(default)]
    pub notices: Vec<Notice>,
    /// 需要在 `config_caps` 里声明 platforms
    #[serde(default)]
    pub platforms: Vec<PlatformStatus>,
    #[serde(default)]
    pub agreement: Option<Agreement>,
}

impl RemoteConfig {
    /// 某个位置要显示的入口，已按 sort 排好。
    pub fn links_at(&self, placement: &str) -> Vec<&Link> {
        let mut v: Vec<&Link> = self
            .links
            .iter()
            .filter(|l| l.placements.iter().any(|p| p == placement))
            .collect();
        v.sort_by_key(|l| l.sort);
        v
    }

    /// 某个平台的维护状态；正常时返回 None。
    pub fn platform(&self, scope: &str) -> Option<&PlatformStatus> {
        self.platforms.iter().find(|p| p.scope == scope)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HelpStep {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub image: Option<Image>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HelpGroup {
    pub id: String,
    pub title: String,
    /// 关联的分类，如 douyin，用来显示平台图标
    #[serde(default)]
    pub scope: Option<String>,
    pub steps: Vec<HelpStep>,
}

/// `/help`：已验签的帮助教程。`groups` 为空时隐藏「帮助」入口。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HelpContent {
    pub version: i64,
    pub groups: Vec<HelpGroup>,
    pub ttl: i64,
    pub iat: i64,
    pub kid: String,
}

/// 一个使用统计计数器（`/events`）。名称和维度必须在后台登记过（`funnel`、`link_click`、`update`、`agreement` 每个产品自带）。
/// 只报次数和类型，**不要**把链接、标题、文件路径放进维度。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Counter {
    pub name: String,
    #[serde(default)]
    pub dims: BTreeMap<String, String>,
    pub count: u64,
}

impl Counter {
    pub fn new(name: &str, count: u64) -> Self {
        Self {
            name: name.into(),
            dims: BTreeMap::new(),
            count,
        }
    }
    /// 加一个维度，如 `.dim("step", "shown")`。
    pub fn dim(mut self, key: &str, value: &str) -> Self {
        self.dims.insert(key.into(), value.into());
        self
    }
    fn key(&self) -> String {
        let dims: Vec<String> = self.dims.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{}?{}", self.name, dims.join("&"))
    }
}

/// 反馈的上下文。只有用户主动勾选「附上出错的链接」时才填 `link`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct FeedbackContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// 要提交的反馈。`category`：parse_fail、download_fail、suggestion、license、other。
#[derive(Debug, Clone, Default, Serialize)]
pub struct NewFeedback {
    pub category: String,
    /// 1~1000 字
    pub content: String,
    /// 联系方式（可选，≤ 100 字）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<FeedbackContext>,
    pub app_version: String,
}

/// 提交成功后的凭据。`secret` 只返回这一次，请保存在本地，凭它查看回复。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FeedbackTicket {
    pub id: String,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FeedbackReply {
    pub content: String,
    pub created_at: i64,
}

/// 反馈的处理状态。`status`：new、processing、replied、closed。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FeedbackView {
    pub id: String,
    pub category: String,
    pub content: String,
    pub created_at: i64,
    pub status: String,
    pub replies: Vec<FeedbackReply>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredKey {
    kid: String,
    public_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedConfig {
    query: String,
    fetched_at: i64,
    data: Value,
}

/// 持久化在本地存储里的状态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    token: Option<String>,
    /// 上次见到的服务器时间（防时钟回拨）
    last_server_time: i64,
    keys: Vec<StoredKey>,
    fingerprint: Option<FingerprintRecord>,
    config: Option<CachedConfig>,
    help: Option<CachedConfig>,
    /// 还没上报的使用统计：日期 → 计数器（当天的累计值）
    #[serde(default)]
    events: BTreeMap<String, BTreeMap<String, Counter>>,
}

/// 服务端只接受最近 30 天的统计，一次最多 500 条（INTEGRATION.md 4.8）。
const EVENTS_MAX_DAYS: i64 = 30;
const EVENTS_BATCH: usize = 500;

/// 需要验签和缓存的内容：/config 和 /help 各存一份。
#[derive(Clone, Copy)]
enum Signed {
    Config,
    Help,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

/// 授权 SDK 的入口。通常在程序启动时创建一个，用 `Arc` 共享。
pub struct Client {
    http: reqwest::Client,
    base: String,
    app_key: String,
    embedded: Vec<PublicKey>,
    storage: Box<dyn Storage>,
    state: Mutex<State>,
    fingerprint: String,
    clock: Clock,
    caps: Vec<String>,
    app_version: Option<String>,
    stats_utc_offset: i64,
}

pub struct ClientBuilder {
    base_url: String,
    app_key: String,
    salt: String,
    keys: Vec<(String, String)>,
    storage: Option<Box<dyn Storage>>,
    data_dir: Option<PathBuf>,
    components: Option<Vec<String>>,
    clock: Option<Clock>,
    timeout: Duration,
    caps: Vec<String>,
    app_version: Option<String>,
    stats_utc_offset: i64,
}

impl ClientBuilder {
    /// 产品的 fingerprint_salt（后台「接入信息」里复制）。
    pub fn fingerprint_salt(mut self, salt: &str) -> Self {
        self.salt = salt.to_string();
        self
    }
    /// 内置的公钥（kid + base64），作为离线验签的兜底。可以调用多次。
    pub fn public_key(mut self, kid: &str, public_key_base64: &str) -> Self {
        self.keys
            .push((kid.to_string(), public_key_base64.to_string()));
        self
    }
    /// 自定义本地存储；默认是「系统钥匙串 + 加密文件」。
    pub fn storage(mut self, storage: Box<dyn Storage>) -> Self {
        self.storage = Some(storage);
        self
    }
    /// 加密文件副本的保存目录；默认是系统的应用数据目录。
    pub fn data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }
    /// 指定机器标识（测试或特殊环境用）；默认自动读取本机。
    pub fn machine_components(mut self, components: Vec<String>) -> Self {
        self.components = Some(components);
        self
    }
    /// 替换时钟（测试用），返回 Unix 秒。
    pub fn clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Some(Box::new(clock));
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    /// 声明软件支持的配置能力，`config()` 会带上 `caps` 参数：
    /// placements（按位置显示入口）、qrcode、copy（入口的动作）、notices（公告）、platforms（平台维护状态）。
    pub fn config_caps(mut self, caps: &[&str]) -> Self {
        self.caps = caps.iter().map(|c| c.to_string()).collect();
        self
    }
    /// 使用统计按哪个时区划分「天」，小时数，默认 8（北京时间）。应与后台产品设置的时区一致。
    pub fn stats_utc_offset_hours(mut self, hours: i64) -> Self {
        self.stats_utc_offset = hours * 3600;
        self
    }
    /// 软件当前版本。`config()` 会带上它，服务端据此过滤公告、计算更新提示方式。
    pub fn app_version(mut self, version: &str) -> Self {
        self.app_version = Some(version.to_string());
        self
    }

    pub fn build(self) -> Result<Client, Error> {
        let embedded = self
            .keys
            .iter()
            .map(|(kid, k)| PublicKey::from_base64(kid, k))
            .collect::<Result<Vec<_>, _>>()?;
        let storage = self.storage.unwrap_or_else(|| {
            storage::default_storage(
                &self.app_key,
                &format!("{}:{}", self.app_key, self.salt),
                self.data_dir.clone(),
            )
        });
        // 本地文件损坏时从头开始（相当于未激活），不让软件因此打不开
        let mut state: State = match storage.load() {
            Ok(Some(raw)) => serde_json::from_slice(&raw).unwrap_or_default(),
            _ => State::default(),
        };
        let components = match self.components {
            Some(c) => c,
            None => fingerprint::machine_components()?,
        };
        let record = fingerprint::compute(&self.salt, &components, state.fingerprint.as_ref());
        let changed = state.fingerprint.as_ref() != Some(&record);
        let fp = record.fingerprint.clone();
        state.fingerprint = Some(record);
        let http = reqwest::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| Error::Network(e.to_string()))?;
        let client = Client {
            http,
            base: self.base_url.trim_end_matches('/').to_string(),
            app_key: self.app_key,
            embedded,
            storage,
            state: Mutex::new(state),
            fingerprint: fp,
            clock: self.clock.unwrap_or_else(|| Box::new(system_now)),
            caps: self.caps,
            app_version: self.app_version,
            stats_utc_offset: self.stats_utc_offset,
        };
        if changed {
            client.persist()?;
        }
        Ok(client)
    }
}

fn system_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn nonce() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("系统随机数不可用");
    hex::encode(b)
}

const LOST_CODES: [&str; 3] = ["token_invalid", "device_mismatch", "revoked"];

impl Client {
    /// 开始配置一个客户端。`base_url` 形如 `https://license.example.com/api/client/v1`。
    pub fn builder(base_url: &str, app_key: &str) -> ClientBuilder {
        ClientBuilder {
            base_url: base_url.to_string(),
            app_key: app_key.to_string(),
            salt: String::new(),
            keys: Vec::new(),
            storage: None,
            data_dir: None,
            components: None,
            clock: None,
            timeout: Duration::from_secs(15),
            caps: Vec::new(),
            app_version: None,
            stats_utc_offset: 8 * 3600,
        }
    }

    /// 最常用的创建方式：接口地址、app_key、fingerprint_salt 和内置公钥（kid, base64）。
    pub fn new(
        base_url: &str,
        app_key: &str,
        fingerprint_salt: &str,
        embedded_public_keys: &[(&str, &str)],
    ) -> Result<Self, Error> {
        let mut b = Self::builder(base_url, app_key).fingerprint_salt(fingerprint_salt);
        for (kid, key) in embedded_public_keys {
            b = b.public_key(kid, key);
        }
        b.build()
    }

    /// 本机的设备指纹（sha256 hex）。
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    fn persist(&self) -> Result<(), Error> {
        let raw = serde_json::to_vec(&*self.state.lock().unwrap()).expect("state serializes");
        self.storage.save(&raw)?;
        Ok(())
    }

    fn keys(&self) -> Vec<PublicKey> {
        let st = self.state.lock().unwrap();
        let mut keys: Vec<PublicKey> = st
            .keys
            .iter()
            .filter_map(|k| PublicKey::from_base64(&k.kid, &k.public_key).ok())
            .collect();
        for k in &self.embedded {
            if !keys.iter().any(|x| x.kid == k.kid) {
                keys.push(k.clone());
            }
        }
        keys
    }

    /// 手动加入一把公钥（通常不需要：SDK 遇到未知 kid 时会自动拉取 /keys）。
    pub fn add_public_key(&self, kid: &str, public_key_base64: &str) -> Result<(), Error> {
        PublicKey::from_base64(kid, public_key_base64)?;
        {
            let mut st = self.state.lock().unwrap();
            st.keys.retain(|k| k.kid != kid);
            st.keys.push(StoredKey {
                kid: kid.into(),
                public_key: public_key_base64.into(),
            });
        }
        self.persist()
    }

    /// 离线判断当前授权（不联网）：验签、核对产品和指纹、离线宽限、防时钟回拨。
    pub fn license(&self) -> LicenseState {
        let (tok, last_seen) = {
            let st = self.state.lock().unwrap();
            (st.token.clone(), st.last_server_time)
        };
        let Some(tok) = tok else {
            return LicenseState::NotActivated;
        };
        let claims = match token::verify(&self.keys(), &tok) {
            Ok(c) => c,
            Err(TokenError::UnknownKey(_)) => {
                return LicenseState::NeedsOnline(Blocked::UnknownKey)
            }
            Err(_) => return LicenseState::NotActivated,
        };
        if claims.app != self.app_key || !claims.fp.eq_ignore_ascii_case(&self.fingerprint) {
            return LicenseState::NotActivated;
        }
        license::evaluate(&claims, self.now(), last_seen)
    }

    /// 某个分类此刻能否使用（离线判断）。
    pub fn allows(&self, scope: &str) -> bool {
        match self.license() {
            LicenseState::Active(l) => l.allows(scope, self.now()),
            _ => false,
        }
    }

    /// 清除本地令牌（不通知服务端）。需要释放激活码时用 [`Client::unbind`]。
    pub fn clear_local(&self) -> Result<(), Error> {
        self.state.lock().unwrap().token = None;
        self.persist()
    }

    // ---------- 联网 ----------

    async fn send<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        bearer: Option<&str>,
    ) -> Result<T, Error> {
        self.send_with(method, path, body, bearer, &[]).await
    }

    async fn send_with<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        bearer: Option<&str>,
        headers: &[(&str, &str)],
    ) -> Result<T, Error> {
        let mut offset = 0i64;
        for attempt in 0..2 {
            let mut req = self
                .http
                .request(method.clone(), format!("{}{}", self.base, path))
                .header("X-App-Key", &self.app_key);
            if let Some(b) = bearer {
                req = req.bearer_auth(b);
            }
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            if let Some(mut b) = body.clone() {
                b["ts"] = json!(self.now() + offset);
                b["nonce"] = json!(nonce());
                req = req.json(&b);
            }
            let resp = req.send().await?;
            let status = resp.status().as_u16();
            let env: Value = resp
                .json()
                .await
                .map_err(|e| Error::Protocol(format!("HTTP {status}：{e}")))?;
            if env["ok"].as_bool() == Some(true) {
                return serde_json::from_value(env["data"].clone())
                    .map_err(|e| Error::Protocol(e.to_string()));
            }
            let err = Error::Api(ApiError {
                status,
                code: env["error"]["code"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_string(),
                message: env["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                detail: env["error"]["detail"].clone(),
            });
            // 本机时钟不准导致 replay 时，按服务器时间校正后重试一次
            if attempt == 0 && err.code() == Some("replay") {
                if let Some(server) = err.detail_i64("server_time") {
                    offset = server - self.now();
                    continue;
                }
            }
            return Err(err);
        }
        unreachable!()
    }

    /// 保存服务端签发的新令牌：先验签（遇到新 kid 自动拉取公钥），并记下服务器时间。
    async fn accept_token(&self, tok: &str) -> Result<(), Error> {
        let claims = match token::verify(&self.keys(), tok) {
            Err(TokenError::UnknownKey(_)) => {
                self.fetch_keys().await?;
                token::verify(&self.keys(), tok)?
            }
            other => other?,
        };
        {
            let mut st = self.state.lock().unwrap();
            st.token = Some(tok.to_string());
            st.last_server_time = st.last_server_time.max(claims.iat);
        }
        self.persist()
    }

    /// 授权被服务端收回时清除本地令牌。
    fn forget_if_lost(&self, e: &Error) {
        if e.code().is_some_and(|c| LOST_CODES.contains(&c)) {
            let _ = self.clear_local();
        }
    }

    /// 激活（`dry_run = true` 只预览激活后的到期时间，不消耗激活码）。会先在本地检查激活码格式。
    pub async fn activate(
        &self,
        code: &str,
        device: &DeviceInfo,
        dry_run: bool,
    ) -> Result<Activation, Error> {
        let code = crate::code::normalize(code)?;
        let body = json!({ "code": code, "device": self.device_json(device), "dry_run": dry_run });
        let res: Activation = self
            .send(reqwest::Method::POST, "/activate", Some(body), None)
            .await?;
        if let Some(tok) = &res.token {
            self.accept_token(tok).await?;
        }
        Ok(res)
    }

    /// 领取试用。
    pub async fn trial(&self, device: &DeviceInfo) -> Result<Activation, Error> {
        let body = json!({ "device": self.device_json(device) });
        let res: Activation = self
            .send(reqwest::Method::POST, "/trial", Some(body), None)
            .await?;
        if let Some(tok) = &res.token {
            self.accept_token(tok).await?;
        }
        Ok(res)
    }

    fn device_json(&self, d: &DeviceInfo) -> Value {
        json!({ "fingerprint": self.fingerprint, "name": d.name, "os": d.os, "app_version": d.app_version })
    }

    fn token(&self) -> Result<String, Error> {
        self.state
            .lock()
            .unwrap()
            .token
            .clone()
            .ok_or(Error::NotActivated)
    }

    /// 续期，返回最新的本地授权状态。授权被收回时（token_invalid / device_mismatch / revoked）清除本地令牌。
    pub async fn refresh(&self, app_version: Option<&str>) -> Result<LicenseState, Error> {
        #[derive(Deserialize)]
        struct R {
            token: String,
        }
        let body = json!({ "token": self.token()?, "fingerprint": self.fingerprint, "app_version": app_version.unwrap_or_default() });
        match self
            .send::<R>(reqwest::Method::POST, "/refresh", Some(body), None)
            .await
        {
            Ok(r) => {
                self.accept_token(&r.token).await?;
                Ok(self.license())
            }
            Err(e) => {
                self.forget_if_lost(&e);
                Err(e)
            }
        }
    }

    /// 到了 refresh_after（或本地授权需要联网）时才续期。返回是否发起了续期。
    pub async fn refresh_if_due(&self, app_version: Option<&str>) -> Result<bool, Error> {
        let due = match self.license() {
            LicenseState::NotActivated => return Ok(false),
            LicenseState::Active(l) => l.refresh_due(self.now()),
            LicenseState::NeedsOnline(_) => true,
        };
        if due {
            self.refresh(app_version).await?;
        }
        Ok(due)
    }

    /// 解绑本机：释放本机所有有效的激活码，剩余时长跟着码走。成功后清除本地令牌。
    pub async fn unbind(&self) -> Result<UnbindResult, Error> {
        let body = json!({ "token": self.token()?, "fingerprint": self.fingerprint });
        match self
            .send::<UnbindResult>(reqwest::Method::POST, "/unbind", Some(body), None)
            .await
        {
            Ok(r) => {
                self.clear_local()?;
                Ok(r)
            }
            Err(e) => {
                self.forget_if_lost(&e);
                Err(e)
            }
        }
    }

    // ---------- 使用统计（/events） ----------

    /// 统计用的「今天」，如 `2026-12-11`（按 [`ClientBuilder::stats_utc_offset_hours`] 的时区）。
    pub fn stats_day(&self) -> String {
        day_string((self.now() + self.stats_utc_offset).div_euclid(86400))
    }

    /// 本地累计一次计数（不联网），保存在本地，由 [`Client::flush_events`] 上报。
    /// 例：`client.track(Counter::new("update", 1).dim("step", "shown").dim("version", "0.2.0"))`。
    /// 「改进产品」类计数器在用户关闭统计时不要调用。
    pub fn track(&self, counter: Counter) -> Result<(), Error> {
        let day = self.stats_day();
        {
            let mut st = self.state.lock().unwrap();
            let slot = st.events.entry(day).or_default();
            slot.entry(counter.key())
                .and_modify(|c| c.count += counter.count)
                .or_insert(counter);
        }
        self.persist()
    }

    /// 上报本地攒下的统计（建议每小时一次、以及退出前）。离线时保留，下次补报；超过 30 天的丢弃。
    /// 上报的是当天的累计值，服务端取最大值，所以重复上报不会重复计数。返回上报的条数。
    pub async fn flush_events(&self) -> Result<usize, Error> {
        let today = self.stats_day();
        let today_n = (self.now() + self.stats_utc_offset).div_euclid(86400);
        let pending: Vec<(String, Vec<Counter>)> = {
            let mut st = self.state.lock().unwrap();
            st.events
                .retain(|d, _| day_number(d).is_some_and(|n| today_n - n < EVENTS_MAX_DAYS));
            st.events
                .iter()
                .map(|(d, m)| (d.clone(), m.values().cloned().collect()))
                .collect()
        };
        let mut sent = 0;
        let mut result = Ok(());
        for (day, counters) in pending {
            let mut ok = true;
            for chunk in counters.chunks(EVENTS_BATCH) {
                match self.report_events(&day, chunk).await {
                    Ok(n) => sent += n,
                    // 网络等暂时性问题：保留，下次补报
                    Err(e) if e.is_transient() => return self.persist().and(Err(e)),
                    // 未登记的计数器等开发错误：这一天的数据永远不会被接受，丢掉，把错误交给调用方
                    Err(e) => {
                        ok = false;
                        result = Err(e);
                        break;
                    }
                }
            }
            // 当天的还要继续累计；以前的报完（或确定报不上）就删掉
            if day != today || !ok {
                self.state.lock().unwrap().events.remove(&day);
            }
        }
        self.persist()?;
        result.map(|_| sent)
    }

    /// 直接上报某一天的计数（累计值）。一般用 [`Client::track`] + [`Client::flush_events`] 就够了。
    /// 自动带上指纹、令牌（已激活时）、app_version 和系统版本。
    pub async fn report_events(&self, day: &str, counters: &[Counter]) -> Result<usize, Error> {
        let list: Vec<Value> = counters
            .iter()
            .map(|c| {
                let mut m = serde_json::Map::new();
                for (k, v) in &c.dims {
                    m.insert(k.clone(), json!(v));
                }
                m.insert("name".into(), json!(c.name));
                m.insert("count".into(), json!(c.count));
                Value::Object(m)
            })
            .collect();
        let mut body = json!({
            "fingerprint": self.fingerprint,
            "app_version": self.app_version.clone().unwrap_or_default(),
            "os": fingerprint::os_version(),
            "day": day,
            "counters": list,
        });
        if let Some(tok) = self.state.lock().unwrap().token.clone() {
            body["token"] = json!(tok);
        }
        #[derive(Deserialize)]
        struct Accepted {
            accepted: usize,
        }
        let r: Accepted = self
            .send(reqwest::Method::POST, "/events", Some(body), None)
            .await?;
        Ok(r.accepted)
    }

    /// 会员中心信息。
    pub async fn status(&self) -> Result<Status, Error> {
        let tok = self.token()?;
        let s: Status = match self
            .send(reqwest::Method::GET, "/status", None, Some(&tok))
            .await
        {
            Ok(s) => s,
            Err(e) => {
                self.forget_if_lost(&e);
                return Err(e);
            }
        };
        {
            let mut st = self.state.lock().unwrap();
            st.last_server_time = st.last_server_time.max(s.server_time);
        }
        self.persist()?;
        Ok(s)
    }

    /// 拉取并保存最新的公钥列表（密钥轮换后用）。
    pub async fn fetch_keys(&self) -> Result<(), Error> {
        #[derive(Deserialize)]
        struct K {
            keys: Vec<StoredKey>,
        }
        let k: K = self.send(reqwest::Method::GET, "/keys", None, None).await?;
        for key in &k.keys {
            PublicKey::from_base64(&key.kid, &key.public_key)?;
        }
        self.state.lock().unwrap().keys = k.keys;
        self.persist()
    }

    /// 获取入口、更新提示、公告等配置。只返回验签通过的内容；在 ttl 内直接用缓存，拉取失败时退回上一份验签通过的缓存。
    /// 用 [`ClientBuilder::config_caps`] 声明的能力和 [`ClientBuilder::app_version`] 会自动带上。
    pub async fn config(&self, locale: &str, channel: &str) -> Result<RemoteConfig, Error> {
        let data = self
            .signed(Signed::Config, self.config_query(locale, channel), false)
            .await?;
        parse(&data)
    }

    /// 忽略缓存，立即重新拉取配置（比如解析失败时，尽快拿到平台维护状态）。
    pub async fn refresh_config(&self, locale: &str, channel: &str) -> Result<RemoteConfig, Error> {
        let data = self
            .signed(Signed::Config, self.config_query(locale, channel), true)
            .await?;
        parse(&data)
    }

    fn config_query(&self, locale: &str, channel: &str) -> String {
        let mut q = format!(
            "/config?locale={}&channel={}",
            urlencode(locale),
            urlencode(channel)
        );
        if let Some(v) = &self.app_version {
            q += &format!("&app_version={}", urlencode(v));
        }
        if !self.caps.is_empty() {
            let caps: Vec<String> = self.caps.iter().map(|c| urlencode(c)).collect();
            q += &format!("&caps={}", caps.join(","));
        }
        q
    }

    /// 帮助教程（未激活也能看）。只返回验签通过的内容；ttl 内用缓存，拉取失败时退回上一份缓存。
    /// 图片由调用方自己下载，并校验 `sha256`。
    pub async fn help(&self, locale: &str) -> Result<HelpContent, Error> {
        let data = self
            .signed(
                Signed::Help,
                format!("/help?locale={}", urlencode(locale)),
                false,
            )
            .await?;
        parse(&data)
    }

    async fn signed(&self, kind: Signed, query: String, force: bool) -> Result<Value, Error> {
        let cached = {
            let st = self.state.lock().unwrap();
            match kind {
                Signed::Config => st.config.clone(),
                Signed::Help => st.help.clone(),
            }
        }
        .filter(|c| c.query == query);
        if let Some(c) = &cached {
            if !force && self.now() < c.fetched_at + c.data["ttl"].as_i64().unwrap_or(0) {
                return Ok(c.data.clone());
            }
        }
        let fetched = async {
            let data: Value = self.send(reqwest::Method::GET, &query, None, None).await?;
            if !jcs::verify_config(&self.keys(), &data) {
                // 可能是新密钥签的：拉一次公钥再验
                self.fetch_keys().await?;
                if !jcs::verify_config(&self.keys(), &data) {
                    return Err(Error::Token(TokenError::BadSignature));
                }
            }
            Ok(data)
        }
        .await;
        match fetched {
            Ok(data) => {
                let entry = Some(CachedConfig {
                    query,
                    fetched_at: self.now(),
                    data: data.clone(),
                });
                {
                    let mut st = self.state.lock().unwrap();
                    match kind {
                        Signed::Config => st.config = entry,
                        Signed::Help => st.help = entry,
                    }
                }
                self.persist()?;
                Ok(data)
            }
            Err(e) => match cached {
                Some(c) if e.is_transient() => Ok(c.data),
                _ => Err(e),
            },
        }
    }

    /// 提交反馈。已激活时自动带上令牌，后台能看到这台设备的权益。返回的 `secret` 请保存在本地。
    pub async fn submit_feedback(&self, fb: &NewFeedback) -> Result<FeedbackTicket, Error> {
        let mut body = serde_json::to_value(fb).expect("feedback serializes");
        body["fingerprint"] = json!(self.fingerprint);
        body["os"] = json!(fingerprint::os_version());
        if let Some(tok) = self.state.lock().unwrap().token.clone() {
            body["token"] = json!(tok);
        }
        self.send(reqwest::Method::POST, "/feedback", Some(body), None)
            .await
    }

    /// 查看一条反馈的处理状态和回复。id 或 secret 不对时返回 `not_found`。
    pub async fn feedback(&self, id: &str, secret: &str) -> Result<FeedbackView, Error> {
        self.send_with(
            reqwest::Method::GET,
            &format!("/feedback/{}", urlencode(id)),
            None,
            None,
            &[("X-Feedback-Secret", secret)],
        )
        .await
    }

    /// 在后台定时续期：到 refresh_after 时续期，失败 10 分钟后重试。需要在 tokio 运行时里调用。
    pub fn spawn_auto_refresh(
        self: &Arc<Self>,
        app_version: Option<String>,
    ) -> tokio::task::JoinHandle<()> {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wait = match me.license() {
                    LicenseState::Active(l) => (l.claims.refresh_after - me.now()).clamp(0, 3600),
                    LicenseState::NeedsOnline(_) => 0,
                    LicenseState::NotActivated => 3600,
                };
                if wait > 0 {
                    tokio::time::sleep(Duration::from_secs(wait as u64)).await;
                    continue;
                }
                if me.refresh_if_due(app_version.as_deref()).await.is_err() {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                }
            }
        })
    }
}

fn parse<T: DeserializeOwned>(data: &Value) -> Result<T, Error> {
    serde_json::from_value(data.clone()).map_err(|e| Error::Protocol(e.to_string()))
}

/// 从 1970-01-01 起的第几天 → `YYYY-MM-DD`（Howard Hinnant 的公历算法）。
fn day_string(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

/// `YYYY-MM-DD` → 从 1970-01-01 起的第几天。
fn day_number(s: &str) -> Option<i64> {
    let mut it = s.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::Entitlement;
    use crate::storage::MemoryStorage;
    use crate::token::{sign_for_test, Claims};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use ed25519_dalek::SigningKey;
    use std::sync::atomic::{AtomicI64, Ordering};

    const IAT: i64 = 1_796_900_000;
    const H: i64 = 3600;

    struct Fixture {
        client: Client,
        now: Arc<AtomicI64>,
        k1: SigningKey,
        k2: SigningKey,
    }

    fn b64(k: &SigningKey) -> String {
        STANDARD.encode(k.verifying_key().to_bytes())
    }

    fn fixture() -> Fixture {
        let now = Arc::new(AtomicI64::new(IAT));
        let k1 = SigningKey::from_bytes(&[1; 32]);
        let k2 = SigningKey::from_bytes(&[2; 32]);
        let n = now.clone();
        let client = Client::builder("http://127.0.0.1:9", "ak_test")
            .fingerprint_salt("fs_test")
            .public_key("k1", &b64(&k1))
            .storage(Box::new(MemoryStorage::default()))
            .machine_components(vec!["machine-1".into()])
            .clock(move || n.load(Ordering::SeqCst))
            .build()
            .unwrap();
        Fixture {
            client,
            now,
            k1,
            k2,
        }
    }

    fn claims(c: &Client) -> Claims {
        Claims {
            iss: "t".into(),
            app: "ak_test".into(),
            sub: "dev_1".into(),
            fp: c.fingerprint().to_string(),
            ent: vec![Entitlement {
                scope: "douyin".into(),
                exp: IAT + 30 * 24 * H,
            }],
            iat: IAT,
            refresh_after: IAT + 12 * H,
            exp: IAT + 7 * 24 * H,
            grace_hours: 72,
            attrs: None,
            lim: vec![],
        }
    }

    /// 模拟收到服务端令牌（跳过网络，直接写入本地状态）
    fn install(c: &Client, tok: String, server_time: i64) {
        let mut st = c.state.lock().unwrap();
        st.token = Some(tok);
        st.last_server_time = server_time;
    }

    #[test]
    fn offline_license_and_grace() {
        let f = fixture();
        assert_eq!(f.client.license(), LicenseState::NotActivated);
        install(
            &f.client,
            sign_for_test(&f.k1, "k1", &claims(&f.client)),
            IAT,
        );
        assert!(f.client.allows("douyin") && !f.client.allows("weibo"));
        f.now.store(IAT + 72 * H + 1, Ordering::SeqCst);
        assert_eq!(
            f.client.license(),
            LicenseState::NeedsOnline(Blocked::OfflineGraceExpired)
        );
        assert!(!f.client.allows("douyin"));
    }

    #[test]
    fn tampered_or_foreign_tokens_rejected() {
        let f = fixture();
        let tok = sign_for_test(&f.k1, "k1", &claims(&f.client));
        // 篡改载荷
        let (head, rest) = tok.split_at(12);
        let flipped = if rest.starts_with('A') { "B" } else { "A" };
        install(&f.client, format!("{head}{flipped}{}", &rest[1..]), IAT);
        assert_eq!(f.client.license(), LicenseState::NotActivated);
        // 别的设备的令牌（指纹不同）
        let mut other = claims(&f.client);
        other.fp = "00".repeat(32);
        install(&f.client, sign_for_test(&f.k1, "k1", &other), IAT);
        assert_eq!(f.client.license(), LicenseState::NotActivated);
        // 别的产品的令牌
        let mut foreign = claims(&f.client);
        foreign.app = "ak_other".into();
        install(&f.client, sign_for_test(&f.k1, "k1", &foreign), IAT);
        assert_eq!(f.client.license(), LicenseState::NotActivated);
        // 用不认识的私钥签的（冒充 k1）
        install(
            &f.client,
            sign_for_test(&f.k2, "k1", &claims(&f.client)),
            IAT,
        );
        assert_eq!(f.client.license(), LicenseState::NotActivated);
    }

    #[test]
    fn clock_rollback() {
        let f = fixture();
        install(
            &f.client,
            sign_for_test(&f.k1, "k1", &claims(&f.client)),
            IAT + 2 * H,
        );
        f.now.store(IAT - H, Ordering::SeqCst);
        assert_eq!(
            f.client.license(),
            LicenseState::NeedsOnline(Blocked::ClockRollback)
        );
    }

    #[test]
    fn key_rotation() {
        let f = fixture();
        // 服务端轮换后用 k2 签发：只内置了 k1 的客户端需要联网拿新公钥
        install(
            &f.client,
            sign_for_test(&f.k2, "k2", &claims(&f.client)),
            IAT,
        );
        assert_eq!(
            f.client.license(),
            LicenseState::NeedsOnline(Blocked::UnknownKey)
        );
        f.client.add_public_key("k2", &b64(&f.k2)).unwrap();
        assert!(f.client.allows("douyin"));
        // 旧的 k1 令牌在轮换期内依然有效
        install(
            &f.client,
            sign_for_test(&f.k1, "k1", &claims(&f.client)),
            IAT,
        );
        assert!(f.client.allows("douyin"));
    }

    #[test]
    fn state_survives_restart() {
        let storage = Arc::new(MemoryStorage::default());
        struct Shared(Arc<MemoryStorage>);
        impl Storage for Shared {
            fn load(&self) -> Result<Option<Vec<u8>>, crate::storage::StorageError> {
                self.0.load()
            }
            fn save(&self, d: &[u8]) -> Result<(), crate::storage::StorageError> {
                self.0.save(d)
            }
            fn clear(&self) -> Result<(), crate::storage::StorageError> {
                self.0.clear()
            }
        }
        let k1 = SigningKey::from_bytes(&[1; 32]);
        let make = |comps: Vec<String>| {
            Client::builder("http://127.0.0.1:9", "ak_test")
                .fingerprint_salt("fs")
                .public_key("k1", &b64(&k1))
                .storage(Box::new(Shared(storage.clone())))
                .machine_components(comps)
                .clock(|| IAT)
                .build()
                .unwrap()
        };
        let three = |d: &str| vec!["guid".to_string(), "uuid".to_string(), d.to_string()];
        let first = make(three("disk-1"));
        install(&first, sign_for_test(&k1, "k1", &claims(&first)), IAT);
        first.persist().unwrap();
        // 重启后、而且换了系统盘：指纹不变，授权仍在
        let second = make(three("disk-2"));
        assert_eq!(second.fingerprint(), first.fingerprint());
        assert!(second.allows("douyin"));
    }

    #[test]
    fn config_formats() {
        // 旧服务端（或没声明 caps）的格式：url 必有，没有新字段
        let old: RemoteConfig = parse(&json!({
            "links": [{ "kind": "purchase", "scope": "douyin", "url": "https://shop", "label": "购买" }],
            "ttl": 21600, "iat": IAT, "kid": "k1",
            "update": { "latest": "0.4.0", "min_supported": "0.3.0", "url": "https://dl" }
        }))
        .unwrap();
        assert_eq!(old.links[0].action, "open_url");
        assert_eq!(old.links[0].url.as_deref(), Some("https://shop"));
        assert!(
            old.notices.is_empty() && old.agreement.is_none() && old.update.unwrap().mode.is_none()
        );

        // 新格式：位置、二维码、公告、平台维护、协议；不认识的字段和取值不报错
        let cfg: RemoteConfig = parse(&json!({
            "links": [
                { "kind": "community", "url": "https://qq", "label": "QQ 群", "placements": ["help"], "sort": 2, "action": "open_url" },
                { "kind": "community", "url": "https://wx", "label": "微信群", "placements": ["help", "future_place"], "sort": 1, "action": "open_url" },
                { "kind": "support", "label": "联系客服", "placements": ["user_center"], "action": "qrcode",
                  "qrcode": { "title": "扫码添加", "copy_text": "kefu", "copy_label": "微信号",
                              "image": { "url": "https://x/a.png", "width": 430, "height": 430, "sha256": "ab" } } },
                { "kind": "brand_new", "label": "新东西", "action": "teleport", "something": 1 }
            ],
            "ttl": 600, "iat": IAT, "kid": "k1",
            "notices": [{ "id": "n_1", "level": "warning", "title": "维护", "content": "今晚恢复", "placement": "banner",
                          "dismissible": true, "ends_at": IAT + 10 }],
            "platforms": [{ "scope": "douyin", "status": "maintenance", "message": "维护中" }],
            "agreement": { "version": 3, "title": "协议", "summary": "摘要" },
            "update": { "latest": "0.4.0", "min_supported": "0.3.0", "url": "", "mode": "forced" }
        }))
        .unwrap();
        let help: Vec<_> = cfg
            .links_at("help")
            .iter()
            .map(|l| l.label.clone().unwrap())
            .collect();
        assert_eq!(help, ["微信群", "QQ 群"]);
        let sup = cfg.links_at("user_center")[0];
        assert!(
            sup.url.is_none() && sup.qrcode.as_ref().unwrap().image.as_ref().unwrap().width == 430
        );
        assert!(cfg.notices[0].active_at(IAT) && !cfg.notices[0].active_at(IAT + 10));
        assert_eq!(cfg.platform("douyin").unwrap().status, "maintenance");
        assert!(cfg.platform("weibo").is_none());
        assert_eq!(cfg.agreement.unwrap().version, 3);
    }

    #[test]
    fn config_query_carries_caps_and_version() {
        let f = fixture();
        assert_eq!(
            f.client.config_query("zh-CN", ""),
            "/config?locale=zh-CN&channel="
        );
        let c = Client::builder("http://127.0.0.1:9", "ak_test")
            .storage(Box::new(MemoryStorage::default()))
            .machine_components(vec!["m".into()])
            .config_caps(&["placements", "qrcode", "notices"])
            .app_version("0.3.0")
            .build()
            .unwrap();
        assert_eq!(
            c.config_query("zh-CN", "taobao"),
            "/config?locale=zh-CN&channel=taobao&app_version=0.3.0&caps=placements,qrcode,notices"
        );
    }

    #[test]
    fn stats_days() {
        for (days, s) in [
            (0, "1970-01-01"),
            (20798, "2026-12-11"),
            (11016, "2000-02-29"),
            (-1, "1969-12-31"),
        ] {
            assert_eq!(day_string(days), s);
            assert_eq!(day_number(s), Some(days));
        }
        let f = fixture();
        // IAT = 2026-12-10 10:53:20 UTC = 北京时间 18:53；再过 6 小时就是北京时间的第二天
        assert_eq!(f.client.stats_day(), "2026-12-10");
        f.now.store(IAT + 6 * H, Ordering::SeqCst);
        assert_eq!(f.client.stats_day(), "2026-12-11");
    }

    #[test]
    fn track_accumulates_per_day_and_dims() {
        let f = fixture();
        let shown = || {
            Counter::new("update", 1)
                .dim("step", "shown")
                .dim("version", "0.2.0")
        };
        f.client.track(shown()).unwrap();
        f.client.track(shown()).unwrap();
        f.client
            .track(
                Counter::new("update", 1)
                    .dim("version", "0.2.0")
                    .dim("step", "installed"),
            )
            .unwrap();
        f.now.store(IAT + 24 * H, Ordering::SeqCst);
        f.client.track(shown()).unwrap();
        let st = f.client.state.lock().unwrap();
        let first = &st.events["2026-12-10"];
        assert_eq!(first.len(), 2);
        assert_eq!(first[&shown().key()].count, 2);
        assert_eq!(st.events["2026-12-11"][&shown().key()].count, 1);
    }

    #[tokio::test]
    async fn flush_keeps_events_when_offline() {
        let f = fixture();
        f.client
            .track(Counter::new("funnel", 3).dim("step", "activation_shown"))
            .unwrap();
        let err = f.client.flush_events().await.unwrap_err();
        assert!(err.is_transient());
        assert_eq!(f.client.state.lock().unwrap().events.len(), 1);
        // 超过 30 天的不再补报
        f.now.store(IAT + 31 * 24 * H, Ordering::SeqCst);
        let _ = f.client.flush_events().await;
        assert!(f.client.state.lock().unwrap().events.is_empty());
    }

    #[tokio::test]
    async fn network_errors_are_transient() {
        let f = fixture();
        install(
            &f.client,
            sign_for_test(&f.k1, "k1", &claims(&f.client)),
            IAT,
        );
        let err = f.client.refresh(None).await.unwrap_err();
        assert!(err.is_transient() && !err.is_license_lost(), "{err}");
        // 网络不通不影响离线使用
        assert!(f.client.allows("douyin"));
        assert!(matches!(
            f.client
                .activate("abc", &DeviceInfo::default(), false)
                .await,
            Err(Error::Code(_))
        ));
    }
}
