//! 权益判断。`all` 分类覆盖同一产品下的所有分类。

use serde::{Deserialize, Serialize};

pub const SCOPE_ALL: &str = "all";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entitlement {
    pub scope: String,
    /// 到期时间，Unix 秒
    pub exp: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entitlements(pub Vec<Entitlement>);

impl Entitlements {
    /// `scope` 在 `now` 时刻是否可用：自身有效，或 `all` 有效。
    pub fn allows(&self, scope: &str, now: i64) -> bool {
        self.expires_at(scope).is_some_and(|exp| exp > now)
    }

    /// `scope` 实际的到期时间：自身与 `all` 两者中较晚的那个。
    pub fn expires_at(&self, scope: &str) -> Option<i64> {
        self.0
            .iter()
            .filter(|e| e.scope == scope || e.scope == SCOPE_ALL)
            .map(|e| e.exp)
            .max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ents(list: &[(&str, i64)]) -> Entitlements {
        Entitlements(
            list.iter()
                .map(|(s, e)| Entitlement {
                    scope: s.to_string(),
                    exp: *e,
                })
                .collect(),
        )
    }

    #[test]
    fn scope_must_match() {
        let e = ents(&[("weibo", 200)]);
        assert!(e.allows("weibo", 100));
        assert!(!e.allows("douyin", 100));
    }

    #[test]
    fn all_covers_every_scope() {
        let e = ents(&[("all", 200)]);
        assert!(e.allows("douyin", 100));
        assert!(e.allows("xhs", 100));
    }

    #[test]
    fn expired_is_rejected_and_later_wins() {
        let e = ents(&[("douyin", 50), ("all", 150)]);
        assert!(!e.allows("douyin", 150));
        assert_eq!(e.expires_at("douyin"), Some(150));
    }
}
