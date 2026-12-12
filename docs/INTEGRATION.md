# 授权平台客户端对接文档（v1.1）

> **读者**：要接入激活码授权的软件开发者，以及帮忙写代码的 AI。
> **状态**：v1.1。v1 是激活、续期、解绑、会员中心、获取链接；v1.1 新增「内容与运营」：入口配置、帮助教程、用户反馈、软件更新、公告与平台维护开关、用户协议（4.6、4.9–4.12 和第 10 节）。接口和 SDK 都已实现，并经过自动测试和本地实际运行验证。
> **机器可读的测试数据**：[`testdata/vectors.json`](../testdata/vectors.json)，包含激活码校验位、示例令牌及公钥、配置签名样例、帮助教程签名样例。你的实现必须能通过这些向量。

---

## 0. 给 AI 的接入提示词

如果你让 AI 帮你给一款新软件接入授权，可以把下面这段和本文档一起发给它：

```text
你要给这款软件接入「激活码授权平台」。请严格按照随附的 INTEGRATION.md 实现，不要自行发明接口或字段。
- 产品信息：app_key = <后台复制>，接口地址 = <后台复制>，fingerprint_salt = <后台复制>，公钥 = <后台复制>（内置到软件里作为兜底）。
- Rust 软件直接用 SDK（第 1.5 节），不要自己实现令牌、指纹和存储；其他语言按第 2–7 节自行接入。
- 需要实现：激活弹窗（含获取激活码按钮）、启动时离线校验令牌、每 12 小时自动续期、会员中心（显示到期时间和激活记录）、解绑本机。
- 功能是否可用只看令牌 ent 里该分类或 all 的 exp 是否晚于当前时间（第 6 节）。
- 错误按第 8 节的错误码显示中文提示，不要显示 message 字段。
- 软件里的「联系客服」「代理加盟」「帮助」「反馈」「公告」「检查更新」「用户协议」等都由后台配置，按第 10 节接入，不要写死文字和链接。
- 完成后用 testdata/vectors.json 里的向量写单元测试：激活码校验、令牌验签、篡改令牌必须失败、配置签名验证。
```

---

## 1. 接入前准备（在管理后台操作）

1. **建产品**：系统自动生成 `app_key`、第一把签名密钥 `k1`，以及保留分类 `all`（覆盖全部分类）。
2. **建分类**：比如 `douyin`、`weibo`，或者 `pro`。
3. **建套餐**：选分类，填时长（也可以设为永久）、设备数、换绑规则；按需加次数限制（比如每天 50 次）和功能属性（比如 `watermark=false`）。
4. **配置入口**（后台「内容运营 → 入口配置」）：软件里「购买 / 续费 / 客服 / 代理加盟 / 交流群……」按钮的文字、位置、顺序和点击动作都在后台配置，**不要写死在软件里**。帮助教程、公告、平台维护、用户协议也在「内容运营」里；新版本在「版本发布」里发布；用户反馈在「用户反馈」里回复。
5. 打开产品的「**接入信息**」，复制以下 4 项到软件里：

| 项 | 示例 | 用途 |
|---|---|---|
| `api_base` | `https://license.example.com/api/client/v1` | 接口地址 |
| `app_key` | `ak_r2czkgmz7ydm1p7abv43s1q22r` | 每个请求的 `X-App-Key` 头。它是**公开**的，不是密钥 |
| `fingerprint_salt` | `fs_4a1e5r5swhnjhq45bqfch49g2g` | 计算设备指纹时加的产品盐（第 3 节） |
| `keys` | `[{"kid":"k1","public_key":"FodeWf3f…XVU=","status":"active"}]` | Ed25519 公钥（base64），**内置**到软件里作为兜底 |

---

## 1.5 用 Rust SDK 接入（Rust、Tauri 软件推荐）

```toml
[dependencies]
license-sdk = { git = "https://github.com/linlea666/license-kit" }
```

```rust
use std::sync::Arc;
use license_sdk::{Client, DeviceInfo, LicenseState};

let client = Arc::new(Client::new(api_base, app_key, fingerprint_salt, &[("k1", public_key_base64)])?);

// 启动时离线判断，不联网
match client.license() {
    LicenseState::Active(l) => { /* l.allows("douyin", client.now())、l.expires_at("douyin") */ }
    LicenseState::NeedsOnline(_) => { /* 超过 72 小时没续期、时钟被调回、或遇到新公钥：先联网 refresh */ }
    LicenseState::NotActivated => { /* 显示激活弹窗 */ }
}
client.spawn_auto_refresh(Some(app_version.into()));              // 后台定时续期
let preview = client.activate(code, &DeviceInfo::current(app_version), true).await?;  // 预览
client.activate(code, &DeviceInfo::current(app_version), false).await?;               // 激活
let cfg = client.config("zh-CN", channel).await?;   // 已验签的入口、更新提示、公告、平台维护、协议
let st = client.status().await?;                    // 会员中心
client.unbind().await?;                             // 解绑本机
```

使用 v1.1 的内容与运营功能时，创建客户端时声明能力和版本号（第 10 节）：

```rust
let client = Arc::new(
    Client::builder(api_base, app_key)
        .fingerprint_salt(fingerprint_salt)
        .public_key("k1", public_key_base64)
        .config_caps(&["placements", "qrcode", "copy", "notices", "platforms"])
        .app_version(env!("CARGO_PKG_VERSION"))
        .build()?,
);
let cfg = client.config("zh-CN", channel).await?;
for link in cfg.links_at("user_center") { /* 按 link.action 画按钮 */ }
if let Some(p) = cfg.platform("douyin") { /* 维护中：直接提示 p.message */ }
let cfg = client.refresh_config("zh-CN", channel).await?;      // 解析失败时忽略缓存重新拉
let help = client.help("zh-CN").await?;                          // 帮助教程（已验签）
let ticket = client.submit_feedback(&NewFeedback { category: "parse_fail".into(), content, contact, context, app_version }).await?;
let view = client.feedback(&ticket.id, &ticket.secret).await?;   // 查看回复
```

软件更新不经过 SDK：Tauri 软件直接用官方的 `tauri-plugin-updater`，见 4.11。

**错误处理**：
- `err.code()` 返回第 8 节的错误码；
- `err.is_license_lost()` 为真时，授权已被收回，SDK 已清除本地令牌；
- `err.is_transient()` 为真时，是网络等暂时性问题，可以继续离线使用。

**SDK 已经包含**：
- 机器指纹（第 3 节）；
- 令牌存储：系统钥匙串，加一份加密的本地文件；
- 离线验签、72 小时离线宽限、防时钟回拨；
- 密钥轮换时自动拉取新公钥；
- 本机时钟不准时，按服务器时间校正后重试；
- 配置和帮助教程的验签与缓存；
- 反馈提交时自动带上指纹、令牌和系统版本。

详见 [sdk/rust/README.md](../sdk/rust/README.md)。完整的可运行示例是 `sdk/rust/examples/license-cli.rs`。

---

## 2. 通用约定

### 请求
- 所有请求都带 `X-App-Key: <app_key>`；请求体用 JSON，UTF-8 编码。
- **写操作（POST）的请求体都要带**：
  - `ts`：当前 Unix 秒；
  - `nonce`：16 字节随机数的 hex 编码，共 32 个字符。
- 服务端会拒绝两种请求：和服务器时间相差超过 5 分钟的，以及 10 分钟内重复出现的 nonce。
- 时钟不准时会收到 `replay`，`detail.server_time` 里带着服务器时间，客户端可以据此校正后重试一次。

### 响应
```json
{ "ok": true,  "data": { ... } }
{ "ok": false, "error": { "code": "code_used", "message": "调试用说明", "detail": { ... } } }
```
- **以 `error.code` 判断错误**，它是稳定的英文常量。`message` 只用于调试，不要显示给用户。
- 遇到不认识的 code，统一显示「服务暂时不可用，请稍后再试或联系客服」。

### 限流

| 对象 | 规则 |
|---|---|
| 激活和试用 | 每个 IP 每小时 10 次、每台设备每小时 10 次（`dry_run` 也计数）。连续失败 5 次后冷却 15 分钟，换 IP 也没用，因为同时按设备计。 |
| 用户反馈 | 每台设备每小时 5 条、每天 20 条；每个 IP 每小时 20 条 |
| 检查更新 | 每台设备每分钟 10 次（没带指纹时按 IP） |
| 其他接口 | 每个 IP 每分钟 120 次 |
| 被限流时 | 返回 HTTP 429，错误码 `rate_limited`，`detail.retry_after` 是需要等待的秒数 |

---

## 3. 设备指纹

服务端只要求 `fingerprint` 是 **64 个小写 hex 字符**（sha256 的结果），并且同一台机器每次算出来都一样。推荐算法：

```
fingerprint = hex( sha256( fingerprint_salt + ":" + 机器唯一标识 ) )
```

- **macOS**：机器唯一标识用 `IOPlatformUUID`。
- **Windows**：从 `MachineGuid`、SMBIOS UUID、系统盘序列号三项里取。第一次算出指纹后存进系统钥匙串；以后三项里有两项和当时一致，就继续用存下来的指纹。这样换个硬盘不会被当成新设备。Rust SDK 已经实现了这套逻辑。
- **不要**把原始的机器标识发给服务端。服务端拿到指纹后还会再做一次 HMAC 才存储。

---

## 4. 接口

接口地址前缀 `{api_base}` = `https://<域名>/api/client/v1`。下面的示例都取自本地实际运行。

### 4.1 `POST /activate`：激活

请求：
```json
{
  "code": "dy30 sg5j jay7 84xs 7x8r",
  "device": { "fingerprint": "1ea0a812…f33075", "name": "MacBook Pro", "os": "macos 15.2", "app_version": "0.3.0" },
  "dry_run": false,
  "ts": 1796947860, "nonce": "9f2c6a…（32 个 hex 字符）"
}
```
- **激活码大小写、空格、连字符都无所谓**，服务端会自动规范化。客户端也可以先用第 7 节的算法在本地做校验，提前拦下输错的码。
- `dry_run: true` 用于**激活前预览**：返回激活后各分类的到期时间，**不消耗激活码，也不返回令牌**。用户「已有全平台会员、又买了抖音月卡」时，可以先告诉他抖音会从哪天开始算。

成功：
```json
{ "ok": true, "data": {
  "token": "v4.public.eyJhcHAiOi…",
  "entitlements": [ { "scope": "douyin", "expires_at": 1799539860 } ],
  "device_id": "dev_133gncfxjaq9sm1mqvyg",
  "plan": { "name": "抖音月卡", "scopes": ["douyin"], "duration_days": 30, "duration_sec": 2592000, "lifetime": false },
  "rebind": { "used": 0, "limit": 2, "period_days": 30 },
  "channel": "taobao_a"
} }
```
- 字段说明：
  - `entitlements`：这台设备**所有分类**的到期时间（Unix 秒），不只是这次激活的分类；
  - `plan.lifetime`：为 `true` 表示永久，此时 `duration_days` 为 0，到期时间是 `4102444800`（2100 年）；
  - `plan.attrs`：套餐属性，只在套餐配置了属性时出现；
  - `channel`：这张码所属的渠道，没有渠道时为 `null`。
- **叠加规则**：同一台设备再激活同一分类的码，新到期时间 = max(现在, 该分类到期, `all` 到期) + 时长。
- **重复提交**：同一台设备对同一张码重复激活不会重复加时长，直接返回当前状态。网络重试是安全的。

失败示例：码已在另一台设备使用（这时提示用户「去旧设备解绑，或联系客服」）：
```json
{ "ok": false, "error": { "code": "code_used", "message": "此激活码已在另一台设备使用",
  "detail": { "device_name": "Mac***Pro", "last_seen_at": 1796947860 } } }
```

可能的错误码：`code_format`、`code_not_found`、`code_wrong_product`、`code_used`、`code_expired`、`code_revoked`、`code_frozen`、`device_limit`、`revoked`（本机已被冻结）、`activation_paused`、`version_blocked`、`app_disabled`、`rate_limited`、`replay`、`bad_request`。含义见第 8 节。

### 4.2 `POST /trial`：领取试用

请求：`{ "device": { ...同上 }, "ts", "nonce" }`。
- 成功时的响应结构同 `/activate`，`channel` 为 `null`。
- 每台设备每个产品只能领一次。
- 错误码：
  - `trial_unavailable`：这个产品没开放试用；
  - `trial_used`：已经领过。

### 4.3 `POST /refresh`：续期

请求：
```json
{ "token": "v4.public…", "fingerprint": "1ea0a812…", "app_version": "0.3.0", "ts": 1796947860, "nonce": "…" }
```
- `app_version` 可以不填，但**建议带上**。后台拉黑某个版本时，靠它来拦截。

成功：
```json
{ "ok": true, "data": { "token": "v4.public…", "entitlements": [ { "scope": "douyin", "expires_at": 1802131860 } ], "device_id": "dev_133g…" } }
```
- **令牌本身过期了也能续**：签发后 30 天内都可以续期，超过 30 天返回 `token_invalid`，需要重新激活。
- 激活码被后台作废或冻结后，续期拿到的新令牌里就没有对应的权益了。如果设备上一个有效权益都不剩，返回 `revoked`。

错误码：

| code | 含义 | 客户端怎么办 |
|---|---|---|
| `token_invalid` | 令牌签名不对、不是这个产品的，或者签发已超过 30 天 | **清除本地令牌**，回到未激活状态 |
| `device_mismatch` | 指纹对不上 | 同上 |
| `revoked` | 设备被冻结，或者权益全部被作废、冻结、解绑 | 同上 |
| `version_blocked` | 当前版本被拉黑，或低于后台设置的「最低支持版本」 | **保留本地令牌**，直接进入强制更新界面 |
| `app_disabled` | 产品停用或维护中 | **保留本地令牌**，继续按离线规则使用 |
| `rate_limited`、`replay`、网络错误、5xx | 暂时性问题 | **保留本地令牌**，稍后重试 |

### 4.4 `POST /unbind`：解绑本机

请求：`{ "token", "fingerprint", "ts", "nonce" }`

成功：
```json
{ "ok": true, "data": { "released_codes": 2, "rebind": { "used": 1, "limit": 2, "period_days": 30 } } }
```
- 本机所有有效的码都会被释放，**剩余时长跟着码走**。在新设备上用同一张码激活，拿到的是剩余时间。
- 解绑成功后清除本地令牌。

换绑次数用完时（`next_available_at` 是下次可以换绑的时间）：
```json
{ "ok": false, "error": { "code": "rebind_limit", "message": "换绑次数已用完", "detail": { "next_available_at": 1799539860 } } }
```

**旧设备丢了、没法在旧设备上解绑**：只能联系客服，由后台人工解绑。人工解绑必须填写原因，并且默认不占用用户的换绑次数。

### 4.5 `GET /status`：会员中心

请求头：`X-App-Key` 加上 `Authorization: Bearer <token>`，不需要 ts、nonce。

```json
{ "ok": true, "data": {
  "entitlements": [ { "scope": "douyin", "expires_at": 1802131860 } ],
  "device": { "id": "dev_133g…", "name": "MacBook Pro", "os": "macos 15.2", "status": "active",
              "first_seen_at": 1796947860, "first_activated_at": 1796947860 },
  "rebind": { "used": 0, "limit": 2, "period_days": 30 },
  "activations": [
    { "code": "DY30-****-****-****-7X8R", "source": "code", "plan_name": "抖音月卡", "activated_at": 1796947860,
      "added_days": 30, "added_sec": 2592000, "lifetime": false, "status": "active" }
  ],
  "channel": "taobao_a", "attrs": null, "limits": null, "server_time": 1796947860
} }
```
- `activations[].status` 的取值：`active`、`released`（已解绑）、`frozen`、`revoked`。
- `source` 的取值：`code`（激活码）、`trial`（试用）。

### 4.6 `GET /config?locale=zh-CN&channel=<渠道>&app_version=0.3.0&caps=placements,qrcode,copy,notices,platforms`：入口、更新、公告等配置

**参数**：
- `locale`：界面语言，如 `zh-CN`。
- `channel`：软件安装包里带的渠道标识（比如从哪个店铺下载的），没有就不传。同一个分类，渠道专属的入口优先于默认入口。
- `app_version`：软件当前版本。带上后，服务端按它过滤公告、计算更新的提示方式。
- `caps`：软件支持哪些能力，逗号分隔。**服务端只下发声明过的内容**，所以旧版软件不受影响：

| caps | 作用 |
|---|---|
| `placements` | 入口带上显示位置 `placements`、排序 `sort`、动作 `action`；同一种入口可以有多个（比如两个交流群） |
| `qrcode`、`copy` | 下发「显示二维码」「复制文字」类入口（需同时声明 `placements`）。没声明时只收到「打开网页」类入口 |
| `notices` | 下发公告 `notices` |
| `platforms` | 下发平台维护状态 `platforms`，并把 `ttl` 降为 600 秒，让维护开关 10 分钟内生效 |

**不带 `caps` 时**（v1 的格式，旧版软件看到的就是这样）：

```json
{ "ok": true, "data": {
  "links": [
    { "kind": "purchase", "scope": "douyin", "url": "https://shop.example.com/douyin", "label": "获取抖音激活码", "note": "月卡 ¥19" },
    { "kind": "purchase", "scope": "all", "url": "https://shop.example.com/all", "label": "全平台一次解锁" },
    { "kind": "support", "url": "https://help.example.com", "label": "联系客服" }
  ],
  "ttl": 21600, "iat": 1796947860, "kid": "k1",
  "signature": "wjQRvHy0gBf3-qeZs3DGPWrvHxKeo0xQHrCPuYFwUbAzkDViJuo8oUSuoGcDrGxMyMJNIhOvOo3Zg963loOFCg"
} }
```

**带上 `caps=placements,qrcode,copy,notices,platforms` 时**（示例取自本地实际运行）：

```json
{ "ok": true, "data": {
  "links": [
    { "kind": "purchase", "url": "https://shop.example.com/all", "label": "购买激活码", "placements": ["activation"], "action": "open_url" },
    { "kind": "support", "label": "联系客服", "note": "工作日 9:00–22:00", "placements": ["user_center", "help"], "action": "qrcode",
      "qrcode": { "title": "扫码添加客服微信",
                  "image": { "url": "https://<域名>/api/files/9ab1…e4.png", "width": 430, "height": 430, "sha256": "9ab1…e4" },
                  "copy_text": "jiexi_kefu", "copy_label": "微信号", "hint": "添加时请备注「解析大师」" } },
    { "kind": "agent", "url": "https://agent.example.com", "label": "代理加盟", "placements": ["user_center", "sidebar"], "sort": 2, "action": "open_url" },
    { "kind": "community", "url": "https://wx-group.example.com", "label": "微信群", "placements": ["help"], "sort": 1, "action": "open_url" },
    { "kind": "community", "url": "https://qq-group.example.com", "label": "QQ 群", "placements": ["help"], "sort": 2, "action": "open_url" },
    { "kind": "website", "label": "官网地址", "placements": ["about"], "action": "copy", "qrcode": { "copy_text": "kolcue.com", "copy_label": "网址" } }
  ],
  "update": { "latest": "0.2.0", "min_supported": "0.1.0", "url": "https://example.com/download", "mode": "prompt" },
  "notices": [
    { "id": "n_12", "level": "warning", "title": "抖音解析临时维护", "content": "预计今晚恢复。其他平台不受影响。",
      "placement": "banner", "dismissible": true, "ends_at": 1797086400, "versions": ">=0.1.0 <0.2.0",
      "entry": { "label": "查看详情", "action": "open_url", "url": "https://status.example.com" } }
  ],
  "platforms": [ { "scope": "douyin", "status": "maintenance", "message": "抖音解析维护中，预计今晚恢复", "until": 1797086400 } ],
  "agreement": { "version": 3, "title": "用户协议与隐私政策", "summary": "我们只收集激活所需的设备信息……" },
  "ttl": 600, "iat": 1796947860, "kid": "k1", "signature": "…"
} }
```

**入口（`links[]`）的字段**：

| 字段 | 说明 |
|---|---|
| `kind` | 入口的用途。常用：`purchase` 购买、`renew` 续费、`support` 客服、`faq` 常见问题、`agent` 代理加盟、`community` 交流群、`website` 官网、`tutorial` 视频教程、`terms` 用户协议、`privacy` 隐私政策；后台也可以自定义。软件靠它做业务判断（如激活弹窗按分类找 `purchase`），**按钮上显示什么只看 `label`** |
| `scope` | 分类；为空表示通用 |
| `label` | 按钮文字（≤ 12 字）。软件不要内置默认文字 |
| `note` | 按钮旁的小字（≤ 20 字），可选 |
| `placements` | 显示位置，可多个：`user_center` 用户中心、`help` 帮助页、`activation` 激活弹窗、`sidebar` 侧栏左下角、`about` 关于 / 设置页。**不认识的位置忽略**。为空表示只供业务逻辑使用 |
| `sort` | 同一位置内的排序，小的在前；缺省为 0 |
| `action` | `open_url`：用系统浏览器打开 `url`；`qrcode`：在软件内弹窗显示 `qrcode`；`copy`：复制 `qrcode.copy_text` 并提示「已复制」。**不认识的动作，整个入口不显示** |
| `url` | `action` 为 `open_url` 时才有，只会是 https |
| `qrcode` | `title` 弹窗标题、`image` 二维码图片（`qrcode` 动作必有）、`copy_text` 可复制的文字、`copy_label` 它的名称（如「微信号」）、`hint` 提示语 |

**二维码图片必须校验**：图片地址和 `sha256` 都在签名范围内。客户端下载图片后计算 sha256，**不一致就不显示二维码**，只显示「暂时无法显示二维码，请稍后再试」。这是为了防止二维码在传输途中被替换成诈骗二维码。

**其他字段**：
- `update`：后台设置了版本信息或用了「版本发布」时才有。`latest` 是灰度 100% 的最新正式版，`min_supported` 是最低支持版本，`url` 是下载页，`mode` 是这台设备应有的提示方式（`silent` / `prompt` / `forced`，用了版本发布才有）。用途是**不下载安装包也能在设置页显示「有新版本」**；真正的下载和安装走 4.11。
- `notices`、`platforms`、`agreement`：见第 10 节。

**必须先验签再使用**：
1. 去掉 `signature` 字段；
2. 把剩下的内容按 RFC 8785（JCS）规范化，见第 7 节；
3. 用 `kid` 对应的公钥做 Ed25519 验签；`signature` 是 base64url 编码，没有填充。

**缓存**：验签通过后缓存 `ttl` 秒（带 `platforms` 时是 600 秒，否则 21600 秒）。拉取失败时，使用上一份验签通过的缓存。缓存键要包含完整的查询参数（`caps` 不同，内容就不同）。

### 4.7 `GET /keys`：公钥列表

```json
{ "ok": true, "data": { "keys": [ { "kid": "k1", "public_key": "FodeWf3fDODyIGWZ1h3pj0tCaMgQC1lXiUlwiABjXVU=", "status": "active" } ] } }
```
- `status` 为 `active` 或 `retiring`。轮换期间，新旧两把公钥都会返回。
- 内置的公钥找不到令牌的 kid 时，先拉一次 `/keys` 再验签。

### 4.8 `POST /events`：使用统计（可选）

请求：
```json
{ "token": "（可选）", "fingerprint": "…", "app_version": "0.3.0", "os": "macos", "day": "2026-12-10",
  "counters": [ { "name": "download", "platform": "weibo", "kind": "image", "count": 120 },
                { "name": "funnel", "step": "activation_shown", "count": 2 } ],
  "ts": 1796947860, "nonce": "…" }
```
- **怎么上报**：本地累计，每天或每小时报一次；离线时攒着，下次联网补报。Rust SDK 已经实现：`client.track(Counter::new("update", 1).dim("step", "shown").dim("version", "0.2.0"))` 本地累计（不联网），`client.flush_events()` 上报（建议每小时一次、以及退出前；离线时保留，超过 30 天的丢弃）；也可以用 `report_events(day, counters)` 直接上报某一天的累计值。按哪个时区划分「天」用 `ClientBuilder::stats_utc_offset_hours`（默认 8，应与后台产品的时区一致）。
- **只能报后台登记过的计数器和维度**：其他的一律返回 `unknown_counter`。
  - 每个产品自带 `funnel`（维度 `step`）、`link_click`（维度 `kind`、`scope`）、`update`（维度 `step`、`version`，见 4.11）和 `agreement`（维度 `version`，见第 10 节）；
  - 其余计数器在后台「计数器」里添加。
- **报的是累计值，不是增量**：同一设备同一天重复上报时，服务端取最大值，不累加。
- **`day` 的范围**：只接受最近 30 天，按产品时区计算。
- **隐私**：只报次数和类型，**不要**报链接、标题、文件路径等内容。「改进产品」类计数器要在设置里提供关闭开关。
- **平台健康告警**（可选）：如果后台给产品开启了健康检查（比如计数器 `parse`），每次解析按结果计数，维度用 `platform`（平台）和 `result`（结果）。成功时 `result` 用后台配置的值，默认 `ok`；失败时填失败原因，比如 `plugin_broken`、`timeout`。示例：`{ "name": "parse", "platform": "douyin", "result": "ok", "count": 42 }`。

### 4.9 `GET /help?locale=zh-CN`：帮助教程

只需要 `X-App-Key`，**不需要令牌**（未激活的用户也要能看帮助）。

```json
{ "ok": true, "data": {
  "version": 12,
  "groups": [
    { "id": "douyin", "title": "抖音", "scope": "douyin",
      "steps": [
        { "title": "打开作品，点「分享」", "body": "在抖音里打开要下载的视频或图文\n点右侧的箭头图标",
          "image": { "url": "https://<域名>/api/files/3f2a…9c.png", "width": 750, "height": 1334, "sha256": "3f2a…9c" } },
        { "title": "点「复制链接」", "body": "复制后回到软件，会自动识别", "image": null }
      ] },
    { "id": "faq", "title": "常见问题", "scope": null, "steps": [ … ] }
  ],
  "ttl": 21600, "iat": 1796947860, "kid": "k1", "signature": "…"
} }
```

- **验签规则与 `/config` 完全相同**。`testdata/vectors.json` 的 `help` 一节是样例。
- 分组按顺序显示，每组是「第 1 步、第 2 步……」：标题（≤ 300 字，可能较长，要能换行）+ 说明（可能为空；纯文字，可能有换行）+ 可选的截图。`scope` 用来显示平台图标。
- 截图同样要**校验 sha256**，不一致就不显示这张图。
- 后台没发布过教程时返回 `version: 0, groups: []`（不是错误）：软件隐藏「帮助」入口。
- `version` 每次发布都会变大（包括回滚）。版本没变时可以继续用本地缓存的图片。
- 语言匹配：完全相同 > 语言相同（`zh`）> 任意一份已发布的。

### 4.10 用户反馈

**`POST /feedback`：提交**

```json
{ "fingerprint": "1ea0a812…", "token": "（可选：已激活时带上，后台能看到这台设备的权益）",
  "category": "parse_fail", "content": "抖音图文解析不出来", "contact": "微信 abc123",
  "context": { "platform": "douyin", "error_code": "parse", "link": "https://v.douyin.com/xxx/" },
  "app_version": "0.1.0", "os": "macos 15.2", "ts": 1796947860, "nonce": "…" }
```

- `category`：`parse_fail` 解析失败、`download_fail` 下载失败、`suggestion` 建议、`license` 会员 / 激活问题、`other` 其他。
- `content` 1–1000 字；`contact` 可选，≤ 100 字。
- `context` 可选，只认 `platform`（≤ 32 字符）、`error_code`（≤ 64）、`link`（≤ 500，必须是 http(s)），其他字段会被丢掉。
- **隐私**：`link` 只有用户主动勾选「附上出错的链接」时才带。其余字段不要放任何链接、标题、文件路径。
- 这个接口在产品「维护中」时照常可用。

成功：
```json
{ "ok": true, "data": { "id": "fb_5k3x0q9m2a8c1d7e", "secret": "9f2c…（64 个字符）" } }
```
**`secret` 只返回这一次**，客户端保存在本地（和 id 一起），用来查看回复。

错误码：`feedback_invalid`（`detail.field` 指出哪个字段不对）、`rate_limited`、`replay`、`bad_request`。

**`GET /feedback/{id}`：查看处理状态和回复**

请求头带 `X-Feedback-Secret: <secret>`（**不要放在网址里**，网址会被写进各处的访问日志）。

```json
{ "ok": true, "data": {
  "id": "fb_5k3x0q9m2a8c1d7e", "category": "parse_fail", "content": "抖音图文解析不出来", "created_at": 1796947860,
  "status": "replied",
  "replies": [ { "content": "已修复，请更新到 0.1.1", "created_at": 1796990000 } ]
} }
```
- `status`：`new` 待处理、`processing` 处理中、`replied` 已回复、`closed` 已关闭。
- id 不存在或 secret 不对，都返回 404 `not_found`。

### 4.11 `GET /update/{target}/{arch}/{current_version}?channel=stable`：检查更新

**这个接口按 Tauri 更新组件（`tauri-plugin-updater`）的约定实现**，Tauri 软件直接配置使用，不需要 SDK。

- 路径里的 `{target}` 是 `darwin` / `windows` / `linux`，`{arch}` 是 `aarch64` / `x86_64` 等，`{current_version}` 是当前版本号。Tauri 会自动替换 `{{target}}`、`{{arch}}`、`{{current_version}}`。
- 请求头：`X-App-Key`（必填），`X-Device-Fingerprint: <设备指纹>`（用于灰度；不带时只能拿到灰度 100% 的版本）。
- `channel`：`stable`（默认）或 `beta`。测试版用户也会收到正式版，取最新的一个。
- 这个接口在产品「维护中」时照常可用。

**没有可用更新**：HTTP **204**，没有内容。

**有更新**：HTTP 200，**直接是 Tauri 要求的格式，不套 `{ ok, data }`**：

```json
{
  "version": "0.2.0",
  "notes": "- 新增快手实况\n- 修复抖音图文偶尔解析失败",
  "pub_date": "2026-12-20T08:00:00Z",
  "url": "https://cdn.example.com/app/0.2.0/app_0.2.0_aarch64.app.tar.gz",
  "signature": "<打包时生成的 .sig 文件内容>",
  "mode": "prompt",
  "min_supported": "0.1.0",
  "size": 52428800
}
```

- `mode`、`min_supported`、`size` 是平台加的字段，Tauri 会忽略，软件自己读取：
  - `silent`：不弹窗，只在设置页显示「有新版本」；
  - `prompt`：弹窗显示版本号、大小和更新说明，可以「稍后」或「跳过此版本」；
  - `forced`：必须更新才能继续使用。当前版本低于最低支持版本、或者中间跳过的版本里有强制更新的，都会是 `forced`。
- 有多个新版本时只返回最新的一个（跨版本直接升级）。
- macOS 没有对应芯片的安装包时，会使用 `darwin-universal` 的安装包。
- 灰度：`sha256(设备指纹 + 版本号)` 的前 8 字节当作无符号整数（大端），对 100 取余，小于灰度比例即命中。同一台设备的结果固定。
- **安全**：安装包由开发者用「更新签名私钥」签名，软件里内置对应公钥，Tauri 只安装签名正确的包。平台不持有这把私钥，所以即使平台被入侵，也推不了恶意更新。这套密钥和授权令牌的密钥是**两套独立的密钥**。

**Tauri 配置示例**（`tauri.conf.json`）：

```json
{ "plugins": { "updater": {
  "pubkey": "<tauri signer generate 生成的公钥>",
  "endpoints": [ "https://<域名>/api/client/v1/update/{{target}}/{{arch}}/{{current_version}}?channel=stable" ]
} } }
```

请求头在代码里加：`app.updater_builder().header("X-App-Key", APP_KEY)?.header("X-Device-Fingerprint", client.fingerprint())?.build()?`。切换测试版时，用 `endpoints(...)` 换成 `channel=beta` 的地址。

**更新漏斗统计**：用 4.8 的 `/events` 上报计数器 `update`，维度 `step` 取 `shown`（弹出提示）、`accepted`（点了更新）、`skipped`、`downloaded`、`installed`、`failed`，维度 `version` 是目标版本号。后台「版本发布」页会显示这些数字。

**非 Tauri 软件**：按同样的方式请求这个接口，拿到 `url` 后自行下载，并且**必须自己校验签名**（minisign 格式，用内置的更新公钥）后才能安装。`signature` 是 base64 编码的 minisign 签名文件内容。

### 4.12 `GET /api/files/{sha256}.{png|jpg|webp}`：图片

二维码和教程截图的地址就是这个格式，由 `/config`、`/help` 给出，不需要拼。地址里带 sha256，内容永不变化，可以长期缓存；**不需要** `X-App-Key`。下载后仍要校验 sha256。

---

## 5. 授权令牌

**格式**：PASETO `v4.public`（Ed25519），footer 为 `{"kid":"k1"}`。载荷示例如下；其中 `attrs`、`lim` 只在套餐配置了属性和次数限制时才会出现：

```json
{ "iss": "license.example.com", "app": "ak_r2czkgmz7ydm1p7abv43s1q22r", "sub": "dev_133gncfxjaq9sm1mqvyg",
  "fp": "1ea0a8123d5ece99aca0f702e8522a256663db4292ac2a9f96090d3902f33075",
  "ent": [ { "scope": "douyin", "exp": 1799539860 } ],
  "iat": 1796947860, "refresh_after": 1796991060, "exp": 1797552660, "grace_hours": 72,
  "attrs": { "watermark": false },
  "lim": [ { "meter": "download", "window": "day", "limit": 300 } ] }
```

| 字段 | 含义 |
|---|---|
| `ent[].exp` | 各分类权益的真实到期时间。**判断功能能不能用，只看它。** |
| `iat` / `refresh_after` / `exp` | 签发时间 / 建议续期时间（签发后 12 小时）/ 令牌自身有效期（签发后 7 天） |
| `grace_hours` | 离线宽限时长，72 小时 |
| `attrs` | 可选。设备上当前生效套餐合并后的功能属性 |
| `lim` | 可选。各计量项的次数上限，`limit` 为 `null` 表示不限 |

**时间字段都是 Unix 秒整数**，这一点和 PASETO 标准的建议（ISO 8601 字符串）不同。所以**不能用 PASETO 库自带的过期检查**：只用它验签，时间按第 6 节自己比较。

**不用库、自己验签 v4.public**：
1. 令牌 = `v4.public.` + base64url(m ‖ sig) + `.` + base64url(footer)。
2. 解出 payload，最后 64 字节是签名 `sig`，前面是 `m`。`m` 是 JSON 格式的载荷。
3. 计算 `m2 = PAE("v4.public.", m, footer, "")`。
   - `PAE(p1..pn)` = LE64(n) ‖ LE64(len(p1)) ‖ p1 ‖ … ‖ LE64(len(pn)) ‖ pn；
   - LE64 是 8 字节小端无符号整数，最高位清零。
4. 用 `footer.kid` 对应的公钥对 `m2` 做 Ed25519 验签。
5. 检查 `app` 等于自己的 `app_key`、`fp` 等于本机指纹。

可以用现成的库：Rust `pasetors`、Go `aidanwoods.dev/go-paseto`、Python `pyseto`、Node `paseto`。用 `testdata/vectors.json` 的 `token` 一节检验你的实现：`token` 必须验签成功并得到 `claims`，`tampered_token` 必须验签失败。

---

## 6. 客户端判断逻辑（推荐）

```
启动时：
  读出本地保存的令牌（系统钥匙串）→ 用内置公钥（或缓存的 /keys）按 kid 验签
  验签失败、app 或 fp 不符 → 当作未激活
  防时钟回拨：本机时间 < 上次见到的服务器时间（令牌 iat 或 /status 的 server_time）− 5 分钟
              → 判定为时钟被调回，要求联网续期后才能使用付费功能
  离线可用截止 = min(令牌 exp, 令牌 iat + grace_hours × 3600)
  当前时间 > 离线可用截止 → 必须联网续期后才能使用付费功能

某个分类能不能用（R4：all 覆盖全部分类）：
  allows(scope) = 存在 ent 满足 (ent.scope == scope 或 ent.scope == "all") 且 ent.exp > 现在

续期调度：
  联网时，当前时间 ≥ refresh_after 就调用 /refresh；失败按第 4.3 节处理，10 分钟后重试
  成功后保存新令牌，并记下服务器时间
```

**下载过程中会员到期**：由客户端自己决定怎么处理，例如允许把当前这个任务下完。服务端不管。

---

## 7. 激活码与配置签名的算法

**激活码格式**：`PREFIX-XXXX-XXXX-XXXX-XXXX`。
- PREFIX 为 2–6 位，不含 I、L、O。
- 后 16 位是 Crockford Base32（字母表 `0123456789ABCDEFGHJKMNPQRSTVWXYZ`），前 15 位随机，最后 1 位是校验位。
- **规范化**：转大写；O→0，I/L→1；去掉空格、制表符和 `-`。
- **校验**：
  - 规范化后的长度应为 18–22；
  - 设前缀 P = 去掉最后 16 位后剩下的部分，R = 随机部分的 15 位；
  - 校验位 = 字母表[ sha256(P + "-" + R) 第一个字节 & 31 ]。
- **测试向量**：
  - `DY30-7KQ4-M2XH-9TBC-W6P3` 合法；
  - `DY30-7KQ4-M2XH-9TBC-W6PA` 校验位错误；
  - `dy30 7kq4m2xh9tbcw6p3` 规范化后等于第一条。

**配置签名（JCS）**：只会出现对象、数组、字符串、整数、布尔和 null，没有小数。规则：
- 对象的键按 UTF-16 码元升序排列；
- 不输出任何空白；
- 字符串只转义 `"`、`\` 和 0x00–0x1F：`\b \f \n \r \t` 用简写，其余写成 `\u00xx`（小写 hex）；
- 中文、`&`、`<` 等字符原样输出。

`testdata/vectors.json` 的 `config.canonical` 给出了规范化后的确切字符串。

---

## 8. 错误码与建议提示文案

| code | HTTP | 建议给用户看的提示 |
|---|---|---|
| `code_format` | 422 | 激活码格式不对，请检查是否输错 |
| `code_not_found` | 404 | 激活码不存在，请核对后重新输入 |
| `code_wrong_product` | 422 | 这是其他软件的激活码，不能用于本软件 |
| `code_used` | 409 | 此激活码已在「{device_name}」上使用（最后使用 {last_seen_at}）。请在那台设备上解绑，或联系客服 |
| `code_expired` | 410 | 激活码已过期（超过最晚激活日期，或剩余时长已用完） |
| `code_revoked` | 410 | 激活码已失效，请联系客服 |
| `code_frozen` | 423 | 激活码暂时被冻结，请联系客服 |
| `device_limit` | 409 | 这张激活码的可用设备数已满 |
| `rate_limited` | 429 | 操作太频繁，请 {retry_after} 秒后再试 |
| `replay` | 409 | 请求无效，请检查电脑时间是否准确后重试 |
| `token_invalid` | 401 | 授权已失效，请重新激活 |
| `device_mismatch` | 401 | 授权与本机不匹配，请重新激活 |
| `revoked` | 403 | 本机授权已失效，如有疑问请联系客服 |
| `rebind_limit` | 429 | 换绑次数已用完，{next_available_at} 后可再次换绑 |
| `trial_used` | 409 | 本机已经试用过了 |
| `trial_unavailable` | 404 | 本软件暂未开放试用 |
| `activation_paused` | 403 | 暂停激活，请稍后再试 |
| `version_blocked` | 403 | 当前版本已停止服务，请升级到最新版本（直接进入强制更新界面） |
| `app_disabled` | 403 | 服务维护中，请稍后再试（已激活的用户可继续离线使用） |
| `feedback_invalid` | 422 | 反馈内容为空或太长，请修改后再提交 |
| `not_found` | 404 | 查看反馈时：找不到这条反馈（不用提示，从本地记录里删掉即可） |
| `unknown_counter` | 422 | 不提示用户。这是开发错误：计数器没在后台登记 |
| `bad_request` | 400 | 不提示用户。这是开发错误：请求格式不对 |
| `app_unknown` | 401 | 不提示用户。这是开发错误：app_key 填错了 |
| `internal` | 500 | 服务暂时不可用，请稍后再试 |

---

## 9. 与最初约定（开发说明 §5）的差异

全部是**新增**，原有字段的名称、类型和含义都没有改。详细原因见 [DESIGN.md 第 13 节](DESIGN.md)。

1. **令牌载荷**：新增可选字段 `attrs`、`lim`。
2. **`/activate` 和 `/status`**：
   - `plan` 新增 `lifetime`、`duration_sec`、`attrs`；
   - `/status` 新增 `attrs`、`limits`、`server_time` 等字段。
3. **`/config`**：
   - 新增 `kid`、`iat`、可选的 `update`；
   - **签名内容从「links + ttl」扩大为「除 signature 以外的全部字段」，规范化方式按 RFC 8785。已经写了验签代码的需要调整。**
4. **`/refresh`、`/unbind`**：可以带可选的 `app_version`。`/refresh` 的响应新增 `device_id`。
5. **新增接口**：`POST /trial`。
6. **新增错误码**：`trial_used`、`trial_unavailable`、`app_unknown`、`app_disabled`、`activation_paused`、`version_blocked`、`bad_request`、`unknown_counter`、`internal`。
7. **`dry_run`**：响应不含 `token` 和 `device_id`，并带 `"dry_run": true`。
8. **`/quota`**（下载额度，第三阶段）：尚未开放，接口会在 T3 补充到本文档。

**v1.1 新增**（详细原因见 [DESIGN.md 第 17 节](DESIGN.md)）。不带 `caps` 的旧版软件拿到的 `/config` 和原来一样，下面只有第 1 条会影响旧版软件：

1. **最低支持版本会真正拦截**：请求带了 `app_version` 且低于后台的「最低支持版本」时，`/activate`、`/trial`、`/refresh`、`/unbind` 返回 `version_blocked`（以前只有黑名单里的版本才会被拦）。
2. **`/config`**：新增参数 `caps`、`app_version`；入口新增 `placements`、`sort`、`action`、`qrcode`，`url` 只在 `open_url` 时才有；新增 `notices`、`platforms`、`agreement`；`update` 新增 `mode`。
3. **新增接口**：`GET /help`、`POST /feedback`、`GET /feedback/{id}`、`GET /update/{target}/{arch}/{current_version}`、`GET /api/files/{sha256}.{ext}`。
4. **新增错误码**：`feedback_invalid`、`not_found`。
5. **与需求说明的差异**：查看反馈时 secret 放在请求头 `X-Feedback-Secret`，不放在网址里。
6. **Rust SDK**：`Link.url` 改为 `Option<String>`（**升级 SDK 后需要改一处代码**）；新增 `config_caps`、`app_version`、`refresh_config`、`help`、`submit_feedback`、`feedback`；v0.2.2 新增使用统计 `track`、`flush_events`、`report_events`、`stats_day`、`stats_utc_offset_hours`。

---

## 10. 内容与运营功能怎么接（推荐做法）

**入口**（4.6）
- 每个位置（用户中心、帮助页、激活弹窗、侧栏、关于页）用 `cfg.links_at(位置)` 取入口，按顺序画成按钮。文字只用 `label`。
- 点击：`open_url` 用系统浏览器打开；`qrcode` 在软件内弹窗显示二维码（标题、图片、可复制的文字和「复制」按钮、提示语）；`copy` 直接复制 `qrcode.copy_text` 并提示「已复制」。
- 二维码图片校验 sha256，不一致就不显示二维码。
- 用户点了入口可以用 `/events` 的 `link_click` 计数器上报（维度 `kind`、`scope`）。

**帮助**（4.9）
- 侧栏「帮助」打开后调用 `help()`；`groups` 为空时隐藏「帮助」入口。顶部按分组切换，每组按步骤显示。
- 帮助页底部显示位置为 `help` 的入口（如交流群、联系客服）。

**反馈**（4.10）
- 弹窗选类型、写内容、留联系方式（可选），勾选「附上出错的链接」时才带 `context.link`。
- 提交成功后把 `id` 和 `secret` 存在本地，「反馈记录」里逐条用 `feedback(id, secret)` 查看状态和回复。

**更新**（4.11）
- 启动时和每 6 小时检查一次。按 `mode` 处理：`silent` 只在设置页显示，`prompt` 弹窗可稍后或跳过此版本，`forced` 全屏提示只能更新。
- 续期遇到 `version_blocked` 时，保留本地令牌，直接进入强制更新界面。
- 设置页的「有新版本 x.y.z」可以直接用 `/config` 的 `update`，不用下载安装包。

**公告**（4.6 `notices`）
- `banner` 显示在主界面顶部；`modal` 启动时弹出，每个 `id` 只弹一次。
- `dismissible` 为真时用户可以关掉，关掉后同一 `id` 不再显示（本地记录）。
- 配置有缓存，所以要自己按 `starts_at`、`ends_at` 判断此刻是否显示（SDK 的 `Notice::active_at`）。

**平台维护**（4.6 `platforms`）
- 用户粘贴某个平台的链接时先看 `cfg.platform(分类)`：`maintenance` 直接提示 `message`，不发起解析；`degraded` 照常解析，但提示「可能不稳定」。
- 解析失败时调用一次 `refresh_config()`，尽快拿到最新的维护状态。

**用户协议**（4.6 `agreement`）
- 用户协议、隐私政策的网页可以直接在后台「内容运营 → 页面」里用模板写好并发布（网址形如 `https://<域名>/p/<产品标识>/privacy`），再在入口配置里选择这个页面。软件只管打开 `terms`、`privacy` 入口的 `url`，不需要知道页面在哪里。
- 第一次启动、或 `agreement.version` 比本机记录的大时，弹出同意窗口：显示 `title`、`summary`，以及打开 `terms`、`privacy` 入口（位置 `about`）的按钮。用户点「同意」后记下版本号；不同意就退出软件。
- 同意时用 `/events` 上报计数器 `agreement`（维度 `version`），后台能看到各版本的同意人数。
