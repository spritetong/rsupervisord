// Copyright (c) 2026 Sprite Tong <spritetong@gmail.com>
// https://github.com/spritetong/rsupervisord
//
// Licensed under the Mozilla Public License 2.0.
// SPDX-License-Identifier: MPL-2.0

use crate::config::CronZone;
use crate::program::config::ProgramConfig;
use chrono::{DateTime, Local, Utc};
use croner::Cron;
use std::collections::HashMap;
use std::time::Duration;

/// Upper bound on how long the scheduler sleeps between two wall-clock checks.
///
/// Keeps cron firing correctly across suspend/resume and system clock jumps
/// (the `Instant` used by `tokio::time::sleep_until` is monotonic and does not
/// follow the wall clock).
const MAX_CRON_WAKE_INTERVAL: Duration = Duration::from_secs(60);

/// An actionable trigger produced when a scheduled cron expression fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CronAction {
    Start {
        name: String,
        group: String,
        expression: String,
    },
    Stop {
        name: String,
        group: String,
        expression: String,
    },
}

impl CronAction {
    /// Returns the target program name.
    #[inline]
    pub fn name(&self) -> &str {
        match self {
            Self::Start { name, .. } | Self::Stop { name, .. } => name,
        }
    }

    /// Returns the target group name.
    #[inline]
    pub fn group(&self) -> &str {
        match self {
            Self::Start { group, .. } | Self::Stop { group, .. } => group,
        }
    }

    /// Returns true if this action stops the program.
    #[inline]
    pub fn is_stop(&self) -> bool {
        matches!(self, Self::Stop { .. })
    }

    /// Returns the firing cron expression.
    #[inline]
    pub fn expression(&self) -> &str {
        match self {
            Self::Start { expression, .. } | Self::Stop { expression, .. } => expression,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CronEntry {
    pub name: String,
    pub group: String,
    pub is_stop: bool,
    pub expression: String,
    pub cron: Cron,
    /// Time zone the expression is evaluated in.
    pub zone: CronZone,
    /// Next fire time, stored in UTC for absolute comparison. The *wall-clock*
    /// interpretation of the expression happens in [`Self::zone`], see
    /// [`next_run_utc`].
    pub next_run: DateTime<Utc>,
}

/// Computes the next occurrence of `cron` strictly after `from_utc`, interpreting
/// the expression in `zone` and returning the result as UTC.
///
/// `croner` resolves patterns against the civil (wall-clock) fields of whatever
/// `DateTime<Tz>` it is handed, and resolves them back through that same time
/// zone. Feeding it a `DateTime<Utc>` therefore evaluates `0 5 * * 0` at 05:00
/// **UTC** — 13:00 in UTC+8 — instead of 05:00 local. Converting to the target
/// zone first (and back to UTC afterwards) keeps comparisons absolute while
/// matching what the operator wrote in the config file.
fn next_run_utc(cron: &Cron, zone: CronZone, from_utc: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match zone {
        CronZone::Local => cron
            .find_next_occurrence(&from_utc.with_timezone(&Local), false)
            .ok()
            .map(|next| next.with_timezone(&Utc)),
        CronZone::Utc => cron.find_next_occurrence(&from_utc, false).ok(),
        CronZone::Named(tz) => cron
            .find_next_occurrence(&from_utc.with_timezone(&tz), false)
            .ok()
            .map(|next| next.with_timezone(&Utc)),
    }
}

/// In-memory table managing active cron schedules for supervised programs.
#[derive(Debug, Default, Clone)]
pub struct CronTable {
    entries: Vec<CronEntry>,
}

impl CronTable {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Constructs a CronTable from resolved program configurations at initialization or reload.
    ///
    /// `cron` / `cron_stop` expressions are evaluated in the program's configured
    /// time zone (see [`ProgramConfig::cron_timezone`]), defaulting to the
    /// daemon's local time zone. Entries whose expression can never match
    /// (e.g. `0 0 30 2 *`) or whose next occurrence cannot be resolved are
    /// skipped.
    pub fn from_configs(configs: &HashMap<String, ProgramConfig>) -> Self {
        let mut table = Self::new();
        let now = Utc::now();

        for (name, cfg) in configs {
            let zone = cfg.cron_timezone.unwrap_or_default();

            if let Some(ref expr) = cfg.cron
                && let Ok(cron) = expr.parse::<Cron>()
                && let Some(next_run) = next_run_utc(&cron, zone, now)
            {
                table.entries.push(CronEntry {
                    name: name.clone(),
                    group: cfg.group.clone(),
                    is_stop: false,
                    expression: expr.clone(),
                    cron,
                    zone,
                    next_run,
                });
            }

            if let Some(ref expr) = cfg.cron_stop
                && let Ok(cron) = expr.parse::<Cron>()
                && let Some(next_run) = next_run_utc(&cron, zone, now)
            {
                table.entries.push(CronEntry {
                    name: name.clone(),
                    group: cfg.group.clone(),
                    is_stop: true,
                    expression: expr.clone(),
                    cron,
                    zone,
                    next_run,
                });
            }
        }

        table
    }

    /// Returns the next scheduled run time for the specified program as an RFC 3339 string.
    ///
    /// The timestamp is rendered in the program's `cron_timezone`, so it carries
    /// that zone's offset (e.g. `2026-12-20T05:00:00+08:00`) and clients render
    /// the same wall-clock time the expression was written for.
    pub fn get_next_run(&self, program_name: &str) -> Option<String> {
        self.entries
            .iter()
            .filter(|e| e.name == program_name && !e.is_stop)
            .min_by_key(|e| e.next_run)
            .map(|e| e.zone.format_rfc3339(e.next_run))
    }

    /// Returns the start cron expression for the specified program.
    pub fn get_cron_expr(&self, program_name: &str) -> Option<String> {
        self.entries
            .iter()
            .find(|e| e.name == program_name && !e.is_stop)
            .map(|e| e.expression.clone())
    }

    /// Calculates the earliest `tokio::time::Instant` when any cron job will become due.
    ///
    /// The returned deadline is clamped to [`MAX_CRON_WAKE_INTERVAL`] so the
    /// scheduler re-checks the wall clock at least once a minute. `Instant` is
    /// monotonic and therefore unaffected by wall-clock jumps (NTP correction,
    /// suspend/resume): without the clamp a single large backwards jump would
    /// delay every subsequent job by the size of the jump.
    pub fn earliest_deadline(&self) -> Option<tokio::time::Instant> {
        let earliest_dt = self.entries.iter().map(|e| e.next_run).min()?;
        let now_dt = Utc::now();

        let dur = if earliest_dt <= now_dt {
            Duration::from_millis(0)
        } else {
            (earliest_dt - now_dt)
                .to_std()
                .unwrap_or(Duration::from_millis(10))
        };

        Some(tokio::time::Instant::now() + dur.min(MAX_CRON_WAKE_INTERVAL))
    }

    /// Pops and returns all actions that are due at or before `now`, advancing their next run time.
    ///
    /// Entries whose next occurrence can no longer be resolved are dropped, so a
    /// stale `next_run` in the past can never turn [`Self::earliest_deadline`]
    /// into a busy loop.
    pub fn pop_due_actions(&mut self, now: DateTime<Utc>) -> Vec<CronAction> {
        let mut actions = Vec::new();
        let mut exhausted: Vec<usize> = Vec::new();

        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if entry.next_run <= now {
                if entry.is_stop {
                    actions.push(CronAction::Stop {
                        name: entry.name.clone(),
                        group: entry.group.clone(),
                        expression: entry.expression.clone(),
                    });
                } else {
                    actions.push(CronAction::Start {
                        name: entry.name.clone(),
                        group: entry.group.clone(),
                        expression: entry.expression.clone(),
                    });
                }

                match next_run_utc(&entry.cron, entry.zone, now) {
                    Some(next) => entry.next_run = next,
                    None => exhausted.push(idx),
                }
            }
        }

        for idx in exhausted.into_iter().rev() {
            self.entries.remove(idx);
        }

        actions
    }

    /// Returns the number of registered cron schedule entries.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if no cron schedules are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cron_table_parsing_and_due_actions() {
        let mut configs = HashMap::new();
        let mut cfg = ProgramConfig::new("cron_worker", "echo 1");
        cfg.cron = Some("*/5 * * * *".to_string());
        configs.insert("cron_worker".to_string(), cfg);

        let mut table = CronTable::from_configs(&configs);
        assert_eq!(table.len(), 1);
        assert!(!table.is_empty());
        assert!(table.get_next_run("cron_worker").is_some());
        assert_eq!(table.get_cron_expr("cron_worker").unwrap(), "*/5 * * * *");

        // Simulate time advancing into the future past next_run
        let future_time = table.entries[0].next_run + chrono::Duration::seconds(1);
        let due = table.pop_due_actions(future_time);
        assert_eq!(due.len(), 1);
        match &due[0] {
            CronAction::Start { name, .. } => {
                assert_eq!(name, "cron_worker");
                assert_eq!(due[0].name(), "cron_worker");
                assert!(!due[0].is_stop());
            }
            _ => panic!("Expected start action"),
        }

        // After pop, next_run should be advanced further into the future
        assert!(table.entries[0].next_run > future_time);
    }

    /// Cron expressions must be evaluated against the daemon's *local* wall
    /// clock, not UTC. Regression test for `0 5 * * 0` firing at 05:00 UTC
    /// (= 13:00 in UTC+8) instead of 05:00 local on Sunday.
    #[test]
    fn test_cron_expression_uses_local_time_zone() {
        use chrono::{Datelike, Timelike};

        let mut configs = HashMap::new();
        let mut cfg = ProgramConfig::new("weekly_backup", "echo 1");
        cfg.cron = Some("0 5 * * 0".to_string());
        configs.insert("weekly_backup".to_string(), cfg);

        let table = CronTable::from_configs(&configs);
        assert_eq!(table.len(), 1);

        let local = table.entries[0].next_run.with_timezone(&Local);
        assert_eq!(local.hour(), 5, "must fire at 05:00 local, got {}", local);
        assert_eq!(local.minute(), 0);
        assert_eq!(local.second(), 0);
        assert_eq!(local.weekday(), chrono::Weekday::Sun);

        // Stored value is the same instant, just in UTC.
        assert_eq!(table.entries[0].next_run, local.with_timezone(&Utc));

        // In a non-UTC zone the UTC hour must differ from the local hour; this
        // is exactly the discrepancy that made weekly jobs fire 8 hours late.
        if local.offset().local_minus_utc() != 0 {
            assert_ne!(table.entries[0].next_run.hour(), 5);
        }

        // The reported string carries the local offset, so UIs render local time.
        let reported = table.get_next_run("weekly_backup").unwrap();
        assert_eq!(reported, local.to_rfc3339());
    }

    /// A pattern that can never match must not be registered (otherwise a stale
    /// `next_run` would make the scheduler spin).
    #[test]
    fn test_cron_never_matching_pattern_is_skipped() {
        let mut configs = HashMap::new();
        let mut cfg = ProgramConfig::new("impossible", "echo 1");
        cfg.cron = Some("0 0 30 2 *".to_string());
        configs.insert("impossible".to_string(), cfg);

        let table = CronTable::from_configs(&configs);
        assert!(table.is_empty());
        assert!(table.earliest_deadline().is_none());
    }

    /// An explicit `cron_timezone` must win over the daemon's local zone: the
    /// schedule is the same wall-clock time everywhere, so the instant differs.
    #[test]
    fn test_cron_expression_honours_explicit_timezone() {
        use chrono::Timelike;

        let mut configs = HashMap::new();
        let mut cfg = ProgramConfig::new("weekly_backup", "echo 1");
        cfg.cron = Some("0 5 * * 0".to_string());
        cfg.cron_stop = Some("0 7 * * 0".to_string());
        cfg.cron_timezone = Some("Asia/Shanghai".parse().unwrap());
        configs.insert("weekly_backup".to_string(), cfg);

        let table = CronTable::from_configs(&configs);
        let start_entry = table
            .entries
            .iter()
            .find(|e| !e.is_stop)
            .expect("start entry");
        let stop_entry = table
            .entries
            .iter()
            .find(|e| e.is_stop)
            .expect("stop entry");
        assert_eq!(start_entry.zone.name(), Some("Asia/Shanghai"));
        assert_eq!(stop_entry.zone.name(), Some("Asia/Shanghai"));

        // 05:00 Shanghai == 21:00 UTC the previous day (UTC+8, no DST).
        let in_zone = start_entry
            .next_run
            .with_timezone(&chrono_tz::Asia::Shanghai);
        assert_eq!(in_zone.hour(), 5, "must fire at 05:00 Shanghai");
        assert_eq!(start_entry.next_run.hour(), 21, "05:00+08:00 is 21:00Z");
        assert_eq!(
            start_entry.next_run.date_naive().succ_opt(),
            Some(in_zone.date_naive())
        );

        let stop_in_zone = stop_entry
            .next_run
            .with_timezone(&chrono_tz::Asia::Shanghai);
        assert_eq!(
            stop_in_zone.hour(),
            7,
            "cron_stop must fire at 07:00 Shanghai"
        );
        assert_eq!(stop_entry.next_run.hour(), 23, "07:00+08:00 is 23:00Z");

        // Reported timestamp carries the configured zone's offset.
        assert!(
            table
                .get_next_run("weekly_backup")
                .unwrap()
                .ends_with("+08:00"),
            "next_cron_run must render in the configured zone"
        );
    }

    /// `utc` pins the schedule regardless of where the daemon runs.
    #[test]
    fn test_cron_expression_utc_zone_is_host_independent() {
        use chrono::Timelike;

        let mut configs = HashMap::new();
        let mut cfg = ProgramConfig::new("utc_job", "echo 1");
        cfg.cron = Some("0 5 * * 0".to_string());
        cfg.cron_timezone = Some(CronZone::Utc);
        configs.insert("utc_job".to_string(), cfg);

        let table = CronTable::from_configs(&configs);
        assert_eq!(table.entries[0].next_run.hour(), 5);
        assert!(
            table.get_next_run("utc_job").unwrap().ends_with("+00:00"),
            "utc zone must report a zero offset"
        );
    }
}
