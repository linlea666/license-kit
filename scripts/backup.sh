#!/bin/sh
# 数据库备份，在 backup 容器里运行（镜像 postgres:16-alpine，自带 pg_dump）。
#   backup.sh now [daily|pre-update|pre-restore]   立即备份一次（默认 daily）
#   backup.sh loop                                 每天 LP_BACKUP_TIME（默认 03:30，按 TZ 时区）备份一次
# 日备份保留 LP_BACKUP_KEEP_DAILY 份，每周日的备份另存一份到 weekly，保留 LP_BACKUP_KEEP_WEEKLY 份；
# 更新前、恢复前的自动备份分开存放，各保留 10 份。文件名不会重复，任何备份都不会覆盖已有文件。
set -eu
umask 077
DIR=/backups
KEEP_DAILY=${LP_BACKUP_KEEP_DAILY:-7}
KEEP_WEEKLY=${LP_BACKUP_KEEP_WEEKLY:-4}

prune() {
	# 按文件名（带时间）倒序，保留最新的若干份
	ls -1 "$1"/lp-*.dump 2>/dev/null | sort -r | tail -n +"$(($2 + 1))" | while read -r f; do rm -f "$f"; done
}

dump() {
	kind=${1:-daily}
	case "$kind" in daily | pre-update | pre-restore) ;; *) echo "未知的备份类型：$kind" >&2; return 2 ;; esac
	mkdir -p "$DIR/$kind" "$DIR/weekly"
	base="$DIR/$kind/lp-$(date +%Y%m%d-%H%M%S)"
	f="$base.dump"
	n=2
	while [ -e "$f" ]; do
		f="$base-$n.dump"
		n=$((n + 1))
	done
	if pg_dump -h postgres -U lp -d lp -Fc -f "$f.part"; then
		mv "$f.part" "$f"
		if [ "$kind" = daily ]; then
			[ "$(date +%u)" = 7 ] && cp "$f" "$DIR/weekly/"
			prune "$DIR/daily" "$KEEP_DAILY"
			prune "$DIR/weekly" "$KEEP_WEEKLY"
		else
			prune "$DIR/$kind" 10
		fi
		date +%s > "$DIR/.last_success"
		rm -f "$DIR/.last_error"
		echo "备份完成：$f（$(du -h "$f" | cut -f1)）"
	else
		rm -f "$f.part"
		date "+%Y-%m-%d %H:%M:%S 备份失败" > "$DIR/.last_error"
		echo "备份失败" >&2
		return 1
	fi
}

case "${1:-now}" in
now) dump "${2:-daily}" ;;
loop)
	echo "每天 ${LP_BACKUP_TIME:-03:30} 自动备份（时区 ${TZ:-UTC}）"
	last=""
	while true; do
		now=$(date +%H:%M)
		today=$(date +%Y%m%d)
		if [ "$now" = "${LP_BACKUP_TIME:-03:30}" ] && [ "$last" != "$today" ]; then
			dump || true
			last=$today
		fi
		sleep 20
	done
	;;
*) echo "用法：backup.sh now|loop" >&2; exit 2 ;;
esac
