use crate::model::{DailyStats, GroupData, ReminderStatus};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone};

pub fn today(group: Option<&GroupData>) -> DailyStats {
    stats_for_day(group, Local::now().date_naive())
}

pub fn recent(group: Option<&GroupData>, days: u32) -> Vec<DailyStats> {
    let days = days.clamp(1, 366);
    let today = Local::now().date_naive();
    (0..days)
        .map(|offset| {
            let date = today - Duration::days(i64::from(days - offset - 1));
            stats_for_day(group, date)
        })
        .collect()
}

fn stats_for_day(group: Option<&GroupData>, date: NaiveDate) -> DailyStats {
    let next_date = date.succ_opt().unwrap_or(date);
    let start = local_day_start(date);
    let end = local_day_start(next_date);
    group
        .map(|group| stats_for_range(group, date, start, end))
        .unwrap_or_else(|| DailyStats {
            date: date.to_string(),
            screen_seconds: 0,
            rested: 0,
            missed: 0,
        })
}

fn local_day_start(date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight is valid");
    Local
        .from_local_datetime(&naive)
        .earliest()
        .unwrap_or_else(|| {
            DateTime::from_timestamp_millis(0)
                .expect("epoch")
                .with_timezone(&Local)
        })
        .timestamp_millis()
}

fn stats_for_range(group: &GroupData, date: NaiveDate, start: i64, end: i64) -> DailyStats {
    let mut ranges: Vec<(i64, i64)> = group
        .intervals
        .values()
        .filter_map(|interval| {
            let clipped_start = interval.started_at.max(start);
            let clipped_end = interval.ended_at.min(end);
            (clipped_end > clipped_start).then_some((clipped_start, clipped_end))
        })
        .collect();
    ranges.sort_unstable_by_key(|range| range.0);

    let mut screen_millis = 0_i64;
    let mut merged: Option<(i64, i64)> = None;
    for (next_start, next_end) in ranges {
        if let Some((current_start, current_end)) = merged {
            if next_start <= current_end {
                merged = Some((current_start, current_end.max(next_end)));
            } else {
                screen_millis += current_end - current_start;
                merged = Some((next_start, next_end));
            }
        } else {
            merged = Some((next_start, next_end));
        }
    }
    if let Some((current_start, current_end)) = merged {
        screen_millis += current_end - current_start;
    }

    let mut rested = 0;
    let mut missed = 0;
    for reminder in group.reminders.values() {
        let Some(resolved_at) = reminder.resolved_at else {
            continue;
        };
        if resolved_at < start || resolved_at >= end {
            continue;
        }
        match reminder.status {
            ReminderStatus::Rested => rested += 1,
            ReminderStatus::Missed => missed += 1,
            ReminderStatus::Pending => {}
        }
    }

    DailyStats {
        date: date.to_string(),
        screen_seconds: screen_millis / 1000,
        rested,
        missed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ReminderRecord, UsageInterval};
    use std::collections::BTreeMap;

    fn interval(id: &str, start: i64, end: i64) -> UsageInterval {
        UsageInterval {
            id: id.into(),
            device_id: id.into(),
            started_at: start,
            ended_at: end,
            updated_at: end,
        }
    }

    #[test]
    fn simultaneous_devices_are_counted_once() {
        let group = GroupData {
            intervals: BTreeMap::from([
                ("mac".into(), interval("mac", 0, 10 * 60 * 1000)),
                ("windows".into(), interval("windows", 0, 10 * 60 * 1000)),
            ]),
            ..GroupData::default()
        };
        let stats = stats_for_range(
            &group,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            0,
            20 * 60 * 1000,
        );
        assert_eq!(stats.screen_seconds, 10 * 60);
    }

    #[test]
    fn adjacent_intervals_do_not_add_extra_time() {
        let group = GroupData {
            intervals: BTreeMap::from([
                ("a".into(), interval("a", 0, 1_000)),
                ("b".into(), interval("b", 1_000, 2_000)),
                ("c".into(), interval("c", 4_000, 5_000)),
            ]),
            ..GroupData::default()
        };
        let stats = stats_for_range(
            &group,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            0,
            10_000,
        );
        assert_eq!(stats.screen_seconds, 3);
    }

    #[test]
    fn resolved_reminders_are_counted_in_their_resolution_day() {
        let record = ReminderRecord {
            id: "one".into(),
            opened_at: 0,
            deadline_at: 300_000,
            rest_duration_secs: 30,
            status: ReminderStatus::Rested,
            closed: false,
            closed_at: None,
            resolved_at: Some(30_000),
            updated_at: 30_000,
        };
        let group = GroupData {
            reminders: BTreeMap::from([(record.id.clone(), record)]),
            ..GroupData::default()
        };
        let stats = stats_for_range(
            &group,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            0,
            300_000,
        );
        assert_eq!(stats.rested, 1);
        assert_eq!(stats.missed, 0);
    }

    #[test]
    fn recent_history_is_ordered_and_bounded() {
        let history = recent(None, 500);
        assert_eq!(history.len(), 366);
        assert!(history.first().unwrap().date < history.last().unwrap().date);
        assert_eq!(
            history.last().unwrap().date,
            Local::now().date_naive().to_string()
        );
    }
}
