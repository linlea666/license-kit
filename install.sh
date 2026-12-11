#!/usr/bin/env bash
# 激活码授权平台：一键安装（Ubuntu 22.04 / 24.04）。可以重复运行，不会删除已有数据。
#
#   curl -fsSL https://raw.githubusercontent.com/linlea666/license-kit/main/install.sh -o /tmp/lp-install.sh
#   sudo bash /tmp/lp-install.sh                 # 默认装到 /opt/license-platform
#
# 无人值守安装可以提前设置：LP_DOMAIN=license.example.com LP_YES=1
set -euo pipefail
umask 022

fail() { printf '\033[1;31m安装失败：\033[0m%s\n' "$*" >&2; exit 1; }
say() { printf '\033[1;32m==>\033[0m %s\n' "$*"; }

[[ "$(id -u)" == 0 ]] || fail '请用 root 运行：sudo bash install.sh'
[[ -r /etc/os-release ]] || fail '无法识别操作系统'
# shellcheck disable=SC1091
source /etc/os-release
[[ "${ID:-}" == ubuntu && ( "${VERSION_ID:-}" == 22.04 || "${VERSION_ID:-}" == 24.04 ) ]] \
	|| fail "只支持 Ubuntu 22.04 / 24.04（当前：${PRETTY_NAME:-未知}）"
case "$(uname -m)" in x86_64 | aarch64) ;; *) fail "不支持的 CPU 架构：$(uname -m)" ;; esac

TARGET=${1:-/opt/license-platform}
REPO=${LP_REPO:-https://github.com/linlea666/license-kit.git}
BRANCH=${LP_BRANCH:-main}
[[ "$TARGET" == /* && "$TARGET" != / ]] || fail '安装目录必须是绝对路径，且不能是根目录'
mkdir -p "$(dirname "$TARGET")"

command -v flock >/dev/null || fail '缺少 flock（apt install util-linux）'
exec 8>"$(dirname "$TARGET")/.license-platform-install.lock"
flock -n 8 || fail '另一个安装正在进行'

avail=$(df -Pk "$(dirname "$TARGET")" | awk 'END {print $4}')
((avail >= 5 * 1024 * 1024)) || fail '至少需要 5 GB 可用磁盘空间'

# 内存小于 2 GB 且没有 swap 时，加 2 GB swap，避免拉镜像或数据库高峰时内存不够
mem_mb=$(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo)
if ((mem_mb < 1900)) && [[ -z "$(swapon --show --noheadings)" ]]; then
	say "内存只有 ${mem_mb} MB，创建 2 GB swap"
	fallocate -l 2G /swapfile 2>/dev/null || dd if=/dev/zero of=/swapfile bs=1M count=2048 status=none
	chmod 600 /swapfile
	mkswap /swapfile >/dev/null
	swapon /swapfile
	grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >>/etc/fstab
fi

need=()
for c in git curl openssl ss; do command -v "$c" >/dev/null || need+=("$c"); done
if ((${#need[@]})); then
	say "安装基础工具：${need[*]}"
	apt-get update -qq
	DEBIAN_FRONTEND=noninteractive apt-get install -y -qq ca-certificates git curl openssl iproute2 >/dev/null
fi

if ! command -v docker >/dev/null || ! docker compose version >/dev/null 2>&1; then
	say '安装 Docker（官方软件源）'
	install -m 0755 -d /etc/apt/keyrings
	curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
	chmod a+r /etc/apt/keyrings/docker.asc
	echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu ${VERSION_CODENAME} stable" \
		>/etc/apt/sources.list.d/docker.list
	apt-get update -qq
	DEBIAN_FRONTEND=noninteractive apt-get install -y -qq docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin >/dev/null
	systemctl enable --now docker >/dev/null
fi
docker compose version >/dev/null 2>&1 || fail 'Docker Compose 安装失败'

if [[ -e "$TARGET" && ! -d "$TARGET/.git" ]]; then
	[[ -d "$TARGET" && -z "$(find "$TARGET" -mindepth 1 -maxdepth 1 -print -quit)" ]] || fail "$TARGET 已有其他内容，不覆盖"
fi
if [[ ! -d "$TARGET/.git" ]]; then
	say "下载部署文件到 $TARGET"
	git clone -q --branch "$BRANCH" --single-branch "$REPO" "$TARGET"
fi
case "$(git -C "$TARGET" remote get-url origin)" in
	https://github.com/linlea666/license-kit | https://github.com/linlea666/license-kit.git | git@github.com:linlea666/license-kit.git) ;;
	"${LP_REPO:-//none}") ;; # 演练时可以指定别的来源
	*) fail "$TARGET 不是 linlea666/license-kit 仓库" ;;
esac

exec bash "$TARGET/lp" install
