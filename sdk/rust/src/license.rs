//! 离线判断（docs/INTEGRATION.md 第 6 节）：离线宽限、防时钟回拨、某个分类此刻能否使用。

use crate::entitlement::Entitlements;
use crate::token::Claims;

/// 本机时间比上次见到的服务器时间早多少秒以上，就判定为时钟被调回。
pub const CLOCK_TOLERANCE: i64 = 300;

/// 本地授权的状态。
// Active 比其他分支大，但这个值很少复制，不值得为它多一层 Box 让调用方的模式匹配变复杂
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum LicenseState {
    /// 没有令牌（未激活、已解绑或授权已被服务端收回）。
    NotActivated,
    /// 可以离线使用。具体某个分类能不能用，调用 [`License::allows`]。
    Active(License),
    /// 有令牌，但必须先联网续期才能继续使用付费功能。
    NeedsOnline(Blocked),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// 超过离线宽限期（默认 72 小时没有成功续期）
    OfflineGraceExpired,
    /// 本机时间早于上次见到的服务器时间，疑似把时钟往回调
    ClockRollback,
    /// 令牌用的是本地还没有的新公钥（密钥轮换后），联网拉取公钥即可
    UnknownKey,
}

/// 一份验签通过、仍在离线宽限期内的授权。
#[derive(Debug, Clone, PartialEq)]
pub struct License {
    pub claims: Claims,
    pub entitlements: Entitlements,
    /// 离线可用的截止时间：min(令牌 exp, iat + grace_hours)
    pub offline_until: i64,
}

impl License {
    /// 某个分类此刻能否使用：仍在离线宽限期内，且该分类或 all 未到期（R4）。
    pub fn allows(&self, scope: &str, now: i64) -> bool {
        now <= self.offline_until && self.entitlements.allows(scope, now)
    }

    /// 某个分类的到期时间（自身与 all 取较晚者）。
    pub fn expires_at(&self, scope: &str) -> Option<i64> {
        self.entitlements.expires_at(scope)
    }

    /// 是否到了建议续期的时间（refresh_after）。
    pub fn refresh_due(&self, now: i64) -> bool {
        now >= self.claims.refresh_after
    }
}

/// 根据已验签的令牌载荷判断本地授权状态。`last_server_time` 是上次见到的服务器时间。
pub fn evaluate(claims: &Claims, now: i64, last_server_time: i64) -> LicenseState {
    if now + CLOCK_TOLERANCE < last_server_time {
        return LicenseState::NeedsOnline(Blocked::ClockRollback);
    }
    let offline_until = claims.exp.min(claims.iat + claims.grace_hours * 3600);
    if now > offline_until {
        return LicenseState::NeedsOnline(Blocked::OfflineGraceExpired);
    }
    LicenseState::Active(License {
        claims: claims.clone(),
        entitlements: Entitlements(claims.ent.clone()),
        offline_until,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::Entitlement;

    const IAT: i64 = 1_796_900_000;
    const H: i64 = 3600;

    fn claims() -> Claims {
        Claims {
            iss: "t".into(),
            app: "ak".into(),
            sub: "dev".into(),
            fp: "fp".into(),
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

    fn active(s: LicenseState) -> License {
        match s {
            LicenseState::Active(l) => l,
            other => panic!("expected active, got {other:?}"),
        }
    }

    #[test]
    fn offline_grace_is_72_hours() {
        let c = claims();
        let l = active(evaluate(&c, IAT + 71 * H, IAT));
        assert!(l.allows("douyin", IAT + 71 * H));
        assert!(!l.allows("weibo", IAT + 71 * H));
        assert!(l.refresh_due(IAT + 13 * H) && !l.refresh_due(IAT + H));
        assert_eq!(l.offline_until, IAT + 72 * H);
        // 72 小时后必须联网，即使令牌本身 7 天才过期、权益 30 天才到期
        assert_eq!(
            evaluate(&c, IAT + 72 * H + 1, IAT),
            LicenseState::NeedsOnline(Blocked::OfflineGraceExpired)
        );
        // 同一份 License 对象跨过截止时间后也不再放行
        assert!(!l.allows("douyin", IAT + 73 * H));
    }

    #[test]
    fn token_exp_caps_grace() {
        let mut c = claims();
        c.exp = IAT + 10 * H;
        assert_eq!(active(evaluate(&c, IAT, IAT)).offline_until, IAT + 10 * H);
    }

    #[test]
    fn clock_rollback_detected() {
        let c = claims();
        let last_seen = IAT + 5 * 24 * H; // 上次续期时服务器说现在是第 5 天
        assert_eq!(
            evaluate(&c, IAT + 24 * H, last_seen),
            LicenseState::NeedsOnline(Blocked::ClockRollback)
        );
        // 5 分钟以内的误差容忍
        assert!(matches!(
            evaluate(&c, IAT - 200, IAT),
            LicenseState::Active(_)
        ));
    }

    #[test]
    fn expired_entitlement_but_valid_token() {
        let mut c = claims();
        c.ent[0].exp = IAT + H;
        let l = active(evaluate(&c, IAT + 2 * H, IAT));
        assert!(!l.allows("douyin", IAT + 2 * H));
        assert_eq!(l.expires_at("douyin"), Some(IAT + H));
    }

    #[test]
    fn all_covers_every_scope() {
        let mut c = claims();
        c.ent = vec![Entitlement {
            scope: "all".into(),
            exp: IAT + 10 * H,
        }];
        let l = active(evaluate(&c, IAT, IAT));
        assert!(l.allows("douyin", IAT) && l.allows("xhs", IAT));
    }
}
