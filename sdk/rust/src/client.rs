//! 联网调用与本地状态管理。接口约定见 docs/INTEGRATION.md 第 4 节。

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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Link {
    pub kind: String,
    #[serde(default)]
    pub scope: Option<String>,
    pub url: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Update {
    pub latest: String,
    pub min_supported: String,
    pub url: String,
}

/// `/config`：已验签的获取链接等配置。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RemoteConfig {
    pub links: Vec<Link>,
    pub ttl: i64,
    pub iat: i64,
    pub kid: String,
    #[serde(default)]
    pub update: Option<Update>,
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
        let mut offset = 0i64;
        for attempt in 0..2 {
            let mut req = self
                .http
                .request(method.clone(), format!("{}{}", self.base, path))
                .header("X-App-Key", &self.app_key);
            if let Some(b) = bearer {
                req = req.bearer_auth(b);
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

    /// 获取链接等配置。只返回验签通过的内容；在 ttl 内直接用缓存，拉取失败时退回上一份验签通过的缓存。
    pub async fn config(&self, locale: &str, channel: &str) -> Result<RemoteConfig, Error> {
        let query = format!(
            "/config?locale={}&channel={}",
            urlencode(locale),
            urlencode(channel)
        );
        let cached = self
            .state
            .lock()
            .unwrap()
            .config
            .clone()
            .filter(|c| c.query == query);
        if let Some(c) = &cached {
            if self.now() < c.fetched_at + c.data["ttl"].as_i64().unwrap_or(0) {
                return parse_config(&c.data);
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
                self.state.lock().unwrap().config = Some(CachedConfig {
                    query,
                    fetched_at: self.now(),
                    data: data.clone(),
                });
                self.persist()?;
                parse_config(&data)
            }
            Err(e) => match cached {
                Some(c) if e.is_transient() => parse_config(&c.data),
                _ => Err(e),
            },
        }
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

fn parse_config(data: &Value) -> Result<RemoteConfig, Error> {
    serde_json::from_value(data.clone()).map_err(|e| Error::Protocol(e.to_string()))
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
