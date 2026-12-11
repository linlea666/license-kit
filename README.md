# license-kit：激活码授权平台（公开部分）

这个仓库包含授权平台对外公开的全部内容。服务端源码在私有仓库里，这里只有编译好的镜像、部署脚本、SDK 和对接文档，**不含任何密钥**。

| 你是谁 | 看这里 |
|---|---|
| 要把平台装到服务器上 | [docs/DEPLOY.md](docs/DEPLOY.md)：一条命令安装，`lp` 命令日常运维 |
| 要给软件接入激活码授权 | [docs/INTEGRATION.md](docs/INTEGRATION.md)：接口、令牌、错误码，以及给 AI 的接入提示词 |
| 用 Rust 写软件 | [sdk/rust](sdk/rust)：`license-sdk = { git = "https://github.com/linlea666/license-kit" }` |
| 要自己实现客户端 | [testdata/vectors.json](testdata/vectors.json)：激活码、令牌、配置签名的测试向量 |

## 安装（Ubuntu 22.04 / 24.04）

```bash
curl -fsSL https://raw.githubusercontent.com/linlea666/license-kit/main/install.sh -o /tmp/lp-install.sh
sudo bash /tmp/lp-install.sh
```

## 日常运维

```bash
lp status      # 运行状态
lp update      # 更新到最新版（先自动备份，失败自动回到原版本）
lp backup      # 立即备份
lp doctor      # 自检
lp help        # 全部命令
```

镜像：`ghcr.io/linlea666/license-kit-api`、`ghcr.io/linlea666/license-kit-web`（amd64 和 arm64）。当前版本见 [VERSION](VERSION)。
