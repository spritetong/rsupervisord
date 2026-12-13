// Copyright (c) 2026 Sprite Tong <spritetong@gmail.com>
// https://github.com/spritetong/rsupervisord
//
// Licensed under the Mozilla Public License 2.0.
// SPDX-License-Identifier: MPL-2.0

//! Time zone selection for `cron` / `cron_stop` expressions.
//!
//! Cron patterns are *civil* (wall-clock) schedules, so they only mean
//! something once a time zone is attached. rsupervisord defaults to the
//! daemon's local time zone (system-cron / systemd semantics) and lets the
//! operator pin an explicit zone per program or globally, mirroring
//! `systemd.timer`'s `Timezone=` and Kubernetes' `CronJob.spec.timeZone`.

use chrono::{DateTime, Local, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Time zone a cron expression is evaluated in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CronZone {
    /// The daemon's system time zone (default; system-cron semantics).
    #[default]
    Local,
    /// UTC regardless of the host time zone.
    Utc,
    /// An explicit IANA time zone, e.g. `Asia/Shanghai`.
    Named(Tz),
}

impl CronZone {
    /// Returns true when this is the implicit local-time default.
    #[inline]
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    /// Formats an instant as RFC 3339 using this zone's UTC offset *at that
    /// instant*, so clients render the wall-clock time the expression was
    /// written for (and DST-correct offsets where applicable).
    pub fn format_rfc3339(&self, instant: DateTime<Utc>) -> String {
        match self {
            Self::Local => instant.with_timezone(&Local).to_rfc3339(),
            Self::Utc => instant.to_rfc3339(),
            Self::Named(tz) => instant.with_timezone(tz).to_rfc3339(),
        }
    }

    /// Returns the IANA name of the active zone, or `None` for the local default.
    pub fn name(&self) -> Option<&'static str> {
        match self {
            Self::Local => None,
            Self::Utc => Some("UTC"),
            Self::Named(tz) => Some(tz.name()),
        }
    }
}

impl FromStr for CronZone {
    type Err = String;

    /// Parses `local`, `utc`/`z`, or an IANA name such as `Asia/Shanghai`
    /// (matched case-insensitively).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let raw = s.trim();
        if raw.is_empty() {
            return Err("time zone must not be empty".to_string());
        }
        if raw.eq_ignore_ascii_case("local") {
            return Ok(Self::Local);
        }
        if raw.eq_ignore_ascii_case("utc") || raw.eq_ignore_ascii_case("z") {
            return Ok(Self::Utc);
        }
        Tz::from_str(raw)
            .or_else(|_| Tz::from_str_insensitive(raw))
            .map(Self::Named)
            .map_err(|_| {
                format!(
                    "unknown time zone '{raw}' (expected 'local', 'utc', or an IANA name such as 'Asia/Shanghai')"
                )
            })
    }
}

impl fmt::Display for CronZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Utc => f.write_str("utc"),
            Self::Named(tz) => f.write_str(tz.name()),
        }
    }
}

impl Serialize for CronZone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for CronZone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<CronZone>().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_keywords_and_iana_names() {
        assert_eq!("local".parse::<CronZone>().unwrap(), CronZone::Local);
        assert_eq!("LOCAL".parse::<CronZone>().unwrap(), CronZone::Local);
        assert_eq!("utc".parse::<CronZone>().unwrap(), CronZone::Utc);
        assert_eq!("Z".parse::<CronZone>().unwrap(), CronZone::Utc);
        assert_eq!(
            "Asia/Shanghai".parse::<CronZone>().unwrap(),
            CronZone::Named(chrono_tz::Asia::Shanghai)
        );
        // Case-insensitive fallback.
        assert_eq!(
            "asia/shanghai".parse::<CronZone>().unwrap(),
            CronZone::Named(chrono_tz::Asia::Shanghai)
        );
        // Surrounding whitespace is tolerated (YAML quoted values, INI).
        assert_eq!(
            " Europe/Berlin ".parse::<CronZone>().unwrap(),
            CronZone::Named(chrono_tz::Europe::Berlin)
        );
    }

    #[test]
    fn test_parse_rejects_unknown_zone() {
        let err = "Mars/Olympus".parse::<CronZone>().unwrap_err();
        assert!(err.contains("unknown time zone"), "got: {err}");
        assert!("".parse::<CronZone>().is_err());
    }

    #[test]
    fn test_default_is_local() {
        assert_eq!(CronZone::default(), CronZone::Local);
        assert!(CronZone::default().is_local());
    }

    #[test]
    fn test_display_and_serde_round_trip() {
        for zone in [
            CronZone::Local,
            CronZone::Utc,
            CronZone::Named(chrono_tz::Asia::Shanghai),
        ] {
            let text = zone.to_string();
            assert_eq!(text.parse::<CronZone>().unwrap(), zone);

            let json = serde_json::to_string(&zone).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<CronZone>(&json).unwrap(), zone);
        }
    }

    #[test]
    fn test_format_rfc3339_uses_zone_offset() {
        // 2026-12-20T00:00:00Z == 08:00 in Shanghai, no DST there.
        let instant = chrono::DateTime::parse_from_rfc3339("2026-12-20T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        assert_eq!(
            CronZone::Named(chrono_tz::Asia::Shanghai).format_rfc3339(instant),
            "2026-12-20T08:00:00+08:00"
        );
        assert_eq!(
            CronZone::Utc.format_rfc3339(instant),
            "2026-12-20T00:00:00+00:00"
        );
        // A DST zone must report the offset in effect at that instant.
        let summer = chrono::DateTime::parse_from_rfc3339("2026-07-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            CronZone::Named(chrono_tz::Europe::Berlin).format_rfc3339(summer),
            "2026-07-01T02:00:00+02:00"
        );
        let winter = chrono::DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            CronZone::Named(chrono_tz::Europe::Berlin).format_rfc3339(winter),
            "2026-12-01T01:00:00+01:00"
        );
    }
}
