#!/usr/bin/env bash
# 激活码授权平台运维命令。安装后可以在任何目录直接运行 lp <命令>（需要 root）。
set -euo pipefail

LP_HOME=$(cd -- "$(dirname -- "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd -P)
cd "$LP_HOME"

fail() { printf '\033[1;31m错误：\033[0m%s\n' "$*" >&2; exit 1; }
say() { printf '\033[1;32m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m注意：\033[0m%s\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
bad() { printf '  \033[31m✗\033[0m %s\n' "$*"; }

usage() {
	cat <<'TXT'
用法：lp <命令>
  status            运行状态、版本、访问地址、最近一次备份
  logs [服务]       实时日志（api、web、postgres、redis、backup），Ctrl+C 退出
  start | stop | restart
  update [版本]     更新到最新版（或指定版本）：先自动备份，失败自动回到原版本
  rollback          回到上一个版本
  backup            立即备份数据库
  restore <文件>    从备份恢复（会先备份当前数据）
  doctor            自检：服务、域名、证书、端口、磁盘、备份、时间同步
  password [用户名] 重置后台密码（默认 admin），并清除二次验证
  monitoring on|off 开启或关闭 Prometheus 监控（只在本机 127.0.0.1:9091）
  version           当前版本
  uninstall         停止并删除容器（数据保留；加 --purge 连数据库一起删除）
TXT
}

compose() { docker compose --project-directory "$LP_HOME" -f "$LP_HOME/docker-compose.yml" "$@"; }

env_get() { grep -E "^$1=" "$LP_HOME/.env" 2>/dev/null | tail -1 | cut -d= -f2- || true; }

env_set() {
	if grep -qE "^$1=" "$LP_HOME/.env"; then
		sed -i "s|^$1=.*|$1=$2|" "$LP_HOME/.env"
	else
		echo "$1=$2" >>"$LP_HOME/.env"
	fi
}

need_root() { [[ "$(id -u)" == 0 ]] || fail "请用 root 运行：sudo lp $*"; }
need_env() { [[ -f "$LP_HOME/.env" ]] || fail '还没有安装，请先运行 install.sh'; }

lock() {
	exec 9>"$LP_HOME/.lp.lock"
	flock -n 9 || fail '另一个安装或更新正在进行'
}

check_repo() {
	local remote
	remote=$(git -C "$LP_HOME" remote get-url origin)
	case "$remote" in
		*github.com[:/]linlea666/license-kit | *github.com[:/]linlea666/license-kit.git) ;;
		*) [[ -n "${LP_REPO:-}" && "$remote" == "$LP_REPO" ]] || fail "部署目录的来源不是 linlea666/license-kit（当前：$remote）" ;;
	esac
	[[ -z "$(git -C "$LP_HOME" status --porcelain --untracked-files=no)" ]] \
		|| fail "部署目录里有文件被修改过（git -C $LP_HOME status 查看）；脚本不会覆盖你的修改"
}

container_health() {
	local id
	id=$(compose ps -q "$1" 2>/dev/null)
	[[ -n "$id" ]] || { echo missing; return; }
	docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$id"
}

wait_healthy() {
	local _
	for _ in $(seq 1 60); do
		if [[ "$(container_health api)" == healthy && "$(container_health web)" == healthy ]]; then
			return 0
		fi
		sleep 2
	done
	return 1
}

public_ip() {
	curl -4 -fsS --max-time 5 https://api.ipify.org 2>/dev/null \
		|| curl -4 -fsS --max-time 5 https://ifconfig.me 2>/dev/null \
		|| hostname -I 2>/dev/null | awk '{print $1}'
}

port_busy() {
	# 被我们自己的 web 容器占用不算
	ss -ltnH "( sport = :$1 )" 2>/dev/null | grep -q . && ! docker ps --format '{{.Ports}}' 2>/dev/null | grep -q ":$1->"
}

ask() {
	# ask <提示> <默认值>：交互时读一行，否则返回默认值
	local reply=""
	if [[ -t 0 ]]; then
		read -rp "$1" reply || true
	fi
	printf '%s' "${reply:-$2}"
}

confirm() {
	[[ "${LP_YES:-}" == 1 ]] && return 0
	[[ -t 0 ]] || return 1
	local reply
	read -rp "$1（输入 yes 确认）：" reply
	[[ "$reply" == yes ]]
}

access_url() {
	local url
	url=$(env_get LP_PUBLIC_URL)
	echo "${url%/}/admin/"
}

# ---------- 安装 ----------

configure() {
	local domain ip resolved mode site url secure http https
	domain=${LP_DOMAIN-$(ask '请输入要绑定的域名（如 license.example.com；暂时没有可以直接回车，用 IP 访问）：' '')}
	domain=$(printf '%s' "$domain" | tr 'A-Z' 'a-z' | tr -d ' ')
	if [[ -n "$domain" && ! "$domain" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ ]]; then
		fail "域名格式不对：$domain"
	fi
	ip=$(public_ip)
	if [[ -n "$domain" ]]; then
		resolved=$(getent ahostsv4 "$domain" 2>/dev/null | awk 'NR==1 {print $1}' || true)
		if [[ "$resolved" != "$ip" ]]; then
			warn "域名 $domain 当前解析到「${resolved:-没有解析}」，本机公网 IP 是 $ip。"
			warn "请到域名服务商把 $domain 的 A 记录指向 $ip。解析生效前，HTTPS 证书会申请失败（生效后会自动重试）。"
			confirm '仍然继续安装吗？' || fail '已取消。改好域名解析后重新运行 install.sh 即可'
		fi
	fi

	if port_busy 80 || port_busy 443; then
		mode=proxy
		warn '80 或 443 端口已被其他程序（如 nginx、宝塔）占用：平台只监听本机 127.0.0.1:8080，由现有的 nginx 转发。'
	elif [[ -n "$domain" ]]; then
		mode=caddy
	else
		mode=http
		warn '没有域名：先用 http://IP 访问。正式使用前请绑定域名，开启 HTTPS（重新配置见部署文档）。'
	fi
	case "$mode" in
		caddy) site=$domain url="https://$domain" secure=true http=80 https=443 ;;
		http) site=:80 url="http://$ip" secure=false http=80 https=127.0.0.1:8443 ;;
		proxy)
			site=:80 http=127.0.0.1:8080 https=127.0.0.1:8443
			if [[ -n "$domain" ]]; then url="https://$domain" secure=true; else url="http://$ip" secure=false; fi
			;;
	esac

	umask 077
	cat >"$LP_HOME/.env" <<ENV
# 激活码授权平台配置（由 install.sh 生成于 $(date '+%Y-%m-%d %H:%M')）
# ⚠️ 下面的密钥丢失后无法恢复：私钥、激活码都依赖它们。请立刻把这个文件另存一份到安全的地方（如密码管理器）。
# ⚠️ 这个文件不在备份里，也不要发给任何人。

LP_VERSION=$(cat "$LP_HOME/VERSION")
LP_MODE=$mode
LP_DOMAIN=$domain
LP_SITE_ADDRESS=$site
LP_PUBLIC_URL=$url
LP_COOKIE_SECURE=$secure
LP_HTTP_BIND=$http
LP_HTTPS_BIND=$https
TZ=${TZ:-Asia/Shanghai}

LP_DB_PASSWORD=$(openssl rand -hex 24)
LP_MASTER_KEY=$(openssl rand -base64 32)
LP_CODE_HMAC_KEY=$(openssl rand -base64 32)
LP_FP_HMAC_KEY=$(openssl rand -base64 32)

LP_BACKUP_TIME=03:30
LP_BACKUP_KEEP_DAILY=7
LP_BACKUP_KEEP_WEEKLY=4
ENV
	chmod 600 "$LP_HOME/.env"
	umask 022
	say "配置已写入 $LP_HOME/.env（模式：$mode）"
}

print_nginx() {
	local domain
	domain=$(env_get LP_DOMAIN)
	cat <<NGINX

把下面这段加到现有 nginx 的站点配置里（证书沿用你现有的配置），然后 nginx -t && systemctl reload nginx：

server {
    listen 443 ssl;
    server_name ${domain:-你的域名};
    # ssl_certificate     /path/to/fullchain.pem;
    # ssl_certificate_key /path/to/privkey.pem;
    client_max_body_size 10m;
    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host \$host;
        proxy_set_header X-Forwarded-For \$proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto \$scheme;
    }
}
NGINX
}

cmd_install() {
	lock
	check_repo
	mkdir -p "$LP_HOME/backups" "$LP_HOME/state"
	[[ -f "$LP_HOME/.env" ]] || configure
	say "下载程序镜像（版本 $(env_get LP_VERSION)）"
	compose pull -q
	say '启动服务'
	compose up -d --remove-orphans || true
	wait_healthy || { compose ps; fail '服务没能在 2 分钟内启动，查看日志：lp logs'; }
	ln -sf "$LP_HOME/lp" /usr/local/bin/lp
	local init
	init=$(compose exec -T api /api admin init </dev/null)
	say '先做一次备份'
	backup_now >/dev/null || warn '首次备份失败，请稍后运行 lp doctor 检查'
	say '安装完成'
	echo
	echo "  后台地址：$(access_url)"
	if grep -q '初始密码' <<<"$init"; then
		echo "  用户名：admin"
		echo "  初始密码：$(sed -n 's/.*初始密码：//p' <<<"$init")"
		echo "  首次登录后需要修改密码，并用手机验证器（微软/Google Authenticator 等）扫码绑定二次验证。"
	fi
	echo
	warn "请现在就把 $LP_HOME/.env 另存一份到安全的地方。这个文件丢了，所有激活码和签名密钥都无法恢复。"
	[[ "$(env_get LP_MODE)" == proxy ]] && print_nginx
	if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q 'Status: active'; then
		warn '检测到 ufw 防火墙已开启，请放行 80 和 443：ufw allow 80,443/tcp'
	fi
	warn '如果用的是云服务器，请在安全组里放行 TCP 80 和 443。'
	echo '日常管理：lp status | lp update | lp backup | lp doctor，完整说明：lp help'
}

# ---------- 更新与回滚 ----------

# 容器里的命令一律不读标准输入：lp 被写进其他脚本时，不会把那个脚本后面的内容「吃掉」
backup_now() { compose exec -T backup sh /scripts/backup.sh now "${1:-daily}" </dev/null; }

apply_version() {
	# apply_version <目标版本>：拉取镜像 → 备份 → 切换 → 健康检查，失败自动回到原版本
	local target=$1 cur prev_saved=""
	cur=$(env_get LP_VERSION)
	if [[ "$target" == "$cur" ]]; then
		say "已经是 $cur"
		compose up -d --remove-orphans >/dev/null || true
		return 0
	fi
	say "下载 $target"
	# LP_TEST_SKIP_PULL=1 只用于演练「新版本启动失败、自动回滚」：使用本机已有的镜像，不去下载
	if [[ "${LP_TEST_SKIP_PULL:-}" != 1 ]]; then
		LP_VERSION=$target compose pull -q api web || fail "下载 $target 失败，没有做任何改动"
	fi
	say '更新前先备份数据库'
	backup_now pre-update || fail '备份失败，为安全起见停止更新'
	# 只把正常运行着的版本记为「上一个版本」，坏掉的版本不能成为回退目标
	[[ -s "$LP_HOME/state/previous_version" ]] && prev_saved=$(cat "$LP_HOME/state/previous_version")
	if [[ "$(container_health api)" == healthy ]]; then
		echo "$cur" >"$LP_HOME/state/previous_version"
	fi
	env_set LP_VERSION "$target"
	say "切换到 $target"
	# 新版本起不来时 compose 会返回错误；这里不能退出，必须继续走到健康检查和自动回滚
	compose up -d --remove-orphans || true
	if wait_healthy; then
		compose up -d --force-recreate --no-deps backup >/dev/null 2>&1 || true
		say "更新完成：$cur → $target，数据和设置都已保留"
		return 0
	fi
	warn "$target 没能正常启动，自动回到 $cur"
	compose logs --tail 50 api || true
	env_set LP_VERSION "$cur"
	if [[ -n "$prev_saved" ]]; then echo "$prev_saved" >"$LP_HOME/state/previous_version"; else rm -f "$LP_HOME/state/previous_version"; fi
	compose up -d --remove-orphans || true
	if wait_healthy; then
		fail "已回到 $cur，服务正常。新版本的问题请把上面的日志发给开发者"
	fi
	fail "回到 $cur 后服务仍未正常，请运行 lp doctor 和 lp logs 排查"
}

cmd_update() {
	lock
	check_repo
	local branch
	branch=$(git -C "$LP_HOME" branch --show-current)
	say "获取最新的部署文件（$branch）"
	git -C "$LP_HOME" fetch -q origin "$branch"
	git -C "$LP_HOME" merge-base --is-ancestor HEAD "origin/$branch" || fail "部署目录有 origin 上没有的提交，停止更新"
	git -C "$LP_HOME" merge -q --ff-only "origin/$branch"
	# 用更新后的 lp 继续（9 号文件描述符继续持有锁）
	exec bash "$LP_HOME/lp" __apply "${1:-$(cat "$LP_HOME/VERSION")}"
}

cmd_rollback() {
	lock
	[[ -s "$LP_HOME/state/previous_version" ]] || fail '没有可以回退的版本'
	apply_version "$(cat "$LP_HOME/state/previous_version")"
}

# ---------- 备份与恢复 ----------

cmd_restore() {
	local file=${1:-} rel
	[[ -n "$file" ]] || { ls -1t "$LP_HOME"/backups/*/*.dump 2>/dev/null | head -20; fail '用法：lp restore <备份文件>（上面是最近的备份）'; }
	file=$(readlink -f "$file")
	[[ -f "$file" && "$file" == "$LP_HOME/backups/"* ]] || fail "备份文件必须在 $LP_HOME/backups/ 里"
	rel=${file#"$LP_HOME/backups/"}
	warn "将用 $rel 覆盖当前数据库。恢复前会先备份一次当前数据。"
	confirm '确定要恢复吗？' || fail '已取消'
	lock
	backup_now pre-restore || fail '备份当前数据失败，停止恢复'
	compose stop api web
	compose exec -T backup pg_restore -h postgres -U lp -d lp --clean --if-exists --no-owner "/backups/$rel" </dev/null \
		|| warn 'pg_restore 报告了一些警告（常见且无害，例如对象不存在）'
	compose start api web || true
	wait_healthy || fail '恢复后服务没能正常启动：lp logs api'
	say "已从 $rel 恢复"
}

# ---------- 状态与自检 ----------

last_backup() {
	local t
	t=$(cat "$LP_HOME/backups/.last_success" 2>/dev/null || true)
	[[ -n "$t" ]] && date -d "@$t" '+%Y-%m-%d %H:%M' || echo '还没有'
}

cmd_status() {
	need_env
	echo "版本：$(env_get LP_VERSION)    模式：$(env_get LP_MODE)    后台：$(access_url)"
	echo "最近一次备份：$(last_backup)"
	echo
	compose ps --format 'table {{.Service}}\t{{.Status}}'
}

cmd_doctor() {
	need_env
	local fails=0 t free domain exp
	echo '自检：'
	systemctl is-active -q docker && ok 'Docker 正在运行' || { bad 'Docker 没有运行'; fails=$((fails + 1)); }
	for s in postgres redis api web backup; do
		local h
		h=$(container_health "$s")
		[[ "$h" == healthy || ( "$s" == backup && "$h" == running ) ]] && ok "$s：$h" || { bad "$s：$h"; fails=$((fails + 1)); }
	done
	[[ "$(stat -c %a "$LP_HOME/.env")" == 600 ]] && ok '.env 权限是 600' || { bad '.env 权限应为 600：chmod 600 .env'; fails=$((fails + 1)); }
	free=$(df -Pk "$LP_HOME" | awk 'END {print int($4/1024/1024)}')
	((free >= 2)) && ok "磁盘剩余 ${free} GB" || { bad "磁盘只剩 ${free} GB"; fails=$((fails + 1)); }
	t=$(cat "$LP_HOME/backups/.last_success" 2>/dev/null || echo 0)
	if (($(date +%s) - t < 26 * 3600)); then ok "最近一次备份：$(last_backup)"; else bad "超过 26 小时没有成功备份（最近：$(last_backup)）：lp backup"; fails=$((fails + 1)); fi
	[[ -f "$LP_HOME/backups/.last_error" ]] && { bad "上次备份出错：$(cat "$LP_HOME/backups/.last_error")"; fails=$((fails + 1)); }
	if timedatectl show -p NTPSynchronized --value 2>/dev/null | grep -q yes; then ok '系统时间已同步（二次验证码和防重放都依赖准确的时间）'; else bad '系统时间未同步：timedatectl set-ntp true'; fails=$((fails + 1)); fi
	domain=$(env_get LP_DOMAIN)
	if [[ -n "$domain" ]]; then
		local resolved ip
		resolved=$(getent ahostsv4 "$domain" | awk 'NR==1 {print $1}' || true)
		ip=$(public_ip)
		[[ "$resolved" == "$ip" ]] && ok "域名 $domain 解析到本机 $ip" || { bad "域名 $domain 解析到「${resolved:-无}」，本机是 $ip"; fails=$((fails + 1)); }
		if [[ "$(env_get LP_MODE)" == caddy ]]; then
			exp=$(echo | timeout 10 openssl s_client -connect "$domain:443" -servername "$domain" 2>/dev/null | openssl x509 -noout -enddate 2>/dev/null | cut -d= -f2 || true)
			[[ -n "$exp" ]] && ok "HTTPS 证书有效期至 $exp（Caddy 自动续期）" || { bad 'HTTPS 证书还没申请到（检查域名解析和 80/443 端口）'; fails=$((fails + 1)); }
		fi
	fi
	local code
	code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 https://ghcr.io/v2/ || true)
	[[ "$code" == 200 || "$code" == 401 ]] && ok '能连上镜像仓库 ghcr.io（更新需要）' || { bad '连不上 ghcr.io，将无法更新'; fails=$((fails + 1)); }
	echo
	((fails == 0)) && say '全部正常' || fail "发现 $fails 个问题"
}

# ---------- 入口 ----------

cmd=${1:-help}
shift || true
case "$cmd" in
	help | -h | --help) usage; exit 0 ;;
	version) env_get LP_VERSION; exit 0 ;;
esac
need_root "$cmd"
case "$cmd" in
	install) cmd_install ;;
	__apply) apply_version "$1" ;; # 由 update 调用
	status) cmd_status ;;
	logs) need_env; compose logs -f --tail 200 "$@" ;;
	start) need_env; compose up -d || true; wait_healthy && say '已启动' || fail '启动后没有通过健康检查：lp logs' ;;
	stop) need_env; compose stop; say '已停止（数据保留）。再次启动：lp start' ;;
	restart) need_env; compose restart || true; wait_healthy && say '已重启' || fail '重启后没有通过健康检查：lp logs' ;;
	update) need_env; cmd_update "$@" ;;
	rollback) need_env; cmd_rollback ;;
	backup) need_env; backup_now ;;
	restore) need_env; cmd_restore "$@" ;;
	doctor) cmd_doctor ;;
	password) need_env; compose exec -T api /api admin reset-password "${1:-admin}" </dev/null ;;
	monitoring)
		need_env
		case "${1:-}" in
			on) compose --profile monitoring up -d prometheus && say 'Prometheus 已开启：在你自己的电脑上运行 ssh -L 9091:127.0.0.1:9091 root@服务器，然后打开 http://127.0.0.1:9091' ;;
			off) compose --profile monitoring stop prometheus && say 'Prometheus 已关闭' ;;
			*) fail '用法：lp monitoring on|off' ;;
		esac
		;;
	uninstall)
		need_env
		if [[ "${1:-}" == --purge ]]; then
			warn '将删除所有容器和数据库数据（备份文件和 .env 保留在部署目录）。'
			confirm '确定要彻底删除吗？' || fail '已取消'
			compose --profile monitoring down -v
		else
			confirm '确定要停止并删除容器吗？（数据库数据保留，可以用 lp start 重新启动）' || fail '已取消'
			compose --profile monitoring down
		fi
		rm -f /usr/local/bin/lp
		say "已卸载。部署目录 $LP_HOME 仍保留（含 .env 和 backups）。"
		;;
	*) usage; fail "未知命令：$cmd" ;;
esac
