use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const DEFAULT_USAGE_THRESHOLD_SECS: u64 = 30 * 60;
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;
pub const DEFAULT_REST_DURATION_SECS: u64 = 30;
pub const DEFAULT_REMINDER_TIMEOUT_SECS: u64 = 5 * 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SharedPolicy {
    pub usage_threshold_secs: u64,
    pub idle_timeout_secs: u64,
    pub rest_duration_secs: u64,
    pub reminder_timeout_secs: u64,
    pub updated_at: i64,
}

impl Default for SharedPolicy {
    fn default() -> Self {
        Self {
            usage_threshold_secs: DEFAULT_USAGE_THRESHOLD_SECS,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            rest_duration_secs: DEFAULT_REST_DURATION_SECS,
            reminder_timeout_secs: DEFAULT_REMINDER_TIMEOUT_SECS,
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSettings {
    pub group_code: String,
    pub sync_enabled: bool,
    pub auto_start: bool,
    pub mouse_jitter_px: f64,
}

impl Default for LocalSettings {
    fn default() -> Self {
        Self {
            group_code: String::new(),
            sync_enabled: true,
            auto_start: false,
            mouse_jitter_px: 4.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInput {
    pub group_code: String,
    pub sync_enabled: bool,
    pub auto_start: bool,
    pub mouse_jitter_px: f64,
    pub usage_threshold_secs: u64,
    pub idle_timeout_secs: u64,
    pub rest_duration_secs: u64,
    pub reminder_timeout_secs: u64,
}

impl SettingsInput {
    pub fn validate(&self) -> Result<(), String> {
        if !self.group_code.is_empty()
            && (self.group_code.len() != 6
                || !self.group_code.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Err("分组码必须为空或恰好 6 位数字".into());
        }
        if !(60..=6 * 60 * 60).contains(&self.usage_threshold_secs) {
            return Err("连续使用时长应在 1 分钟到 6 小时之间".into());
        }
        if !(10..=10 * 60).contains(&self.idle_timeout_secs) {
            return Err("连续使用重置时间应在 10 秒到 10 分钟之间".into());
        }
        if !(10..=10 * 60).contains(&self.rest_duration_secs) {
            return Err("休息时长应在 10 秒到 10 分钟之间".into());
        }
        if !(60..=30 * 60).contains(&self.reminder_timeout_secs) {
            return Err("提醒窗口时长应在 1 到 30 分钟之间".into());
        }
        if self.rest_duration_secs >= self.reminder_timeout_secs {
            return Err("休息时长必须短于提醒窗口时长".into());
        }
        if !self.mouse_jitter_px.is_finite() || !(0.0..=50.0).contains(&self.mouse_jitter_px) {
            return Err("鼠标抖动阈值应在 0 到 50 像素之间".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageInterval {
    pub id: String,
    pub device_id: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub updated_at: i64,
}

impl UsageInterval {
    pub fn merge(&mut self, other: &Self) {
        self.started_at = self.started_at.min(other.started_at);
        self.ended_at = self.ended_at.max(other.ended_at).max(self.started_at);
        self.updated_at = self.updated_at.max(other.updated_at);
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReminderStatus {
    Pending,
    Rested,
    Missed,
}

impl ReminderStatus {
    fn precedence(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Rested => 1,
            // During a partition a node cannot observe every device. If resolved
            // records conflict after reconnecting, prefer the conservative result.
            Self::Missed => 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReminderRecord {
    pub id: String,
    pub opened_at: i64,
    pub deadline_at: i64,
    pub rest_duration_secs: u64,
    pub status: ReminderStatus,
    pub closed: bool,
    pub closed_at: Option<i64>,
    pub resolved_at: Option<i64>,
    pub updated_at: i64,
}

impl ReminderRecord {
    pub fn merge(&mut self, other: &Self) {
        let other_wins = other.status.precedence() > self.status.precedence()
            || (other.status.precedence() == self.status.precedence()
                && other.updated_at > self.updated_at);
        let (status, resolved_at) = if other_wins {
            (other.status, other.resolved_at)
        } else {
            (self.status, self.resolved_at)
        };

        self.opened_at = self.opened_at.min(other.opened_at);
        self.deadline_at = self.deadline_at.min(other.deadline_at);
        self.closed |= other.closed;
        self.closed_at = match (self.closed_at, other.closed_at) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (left, right) => left.or(right),
        };
        self.updated_at = self.updated_at.max(other.updated_at);
        self.status = status;
        self.resolved_at = resolved_at;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GroupData {
    #[serde(default)]
    pub policy: SharedPolicy,
    #[serde(default)]
    pub intervals: BTreeMap<String, UsageInterval>,
    #[serde(default)]
    pub reminders: BTreeMap<String, ReminderRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "default_store_version")]
    pub version: u32,
    #[serde(default = "random_device_id")]
    pub device_id: String,
    #[serde(default)]
    pub settings: LocalSettings,
    #[serde(default)]
    pub groups: BTreeMap<String, GroupData>,
}

const fn default_store_version() -> u32 {
    1
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: default_store_version(),
            device_id: random_device_id(),
            settings: LocalSettings::default(),
            groups: BTreeMap::new(),
        }
    }
}

impl Store {
    pub fn scope(&self) -> String {
        group_scope(&self.settings.group_code, &self.device_id)
    }

    pub fn ensure_current_group(&mut self) -> &mut GroupData {
        let scope = self.scope();
        self.groups.entry(scope).or_default()
    }

    pub fn current_group(&self) -> Option<&GroupData> {
        self.groups.get(&self.scope())
    }

    pub fn settings_input(&self) -> SettingsInput {
        let policy = self
            .current_group()
            .map(|group| group.policy.clone())
            .unwrap_or_default();
        SettingsInput {
            group_code: self.settings.group_code.clone(),
            sync_enabled: self.settings.sync_enabled,
            auto_start: self.settings.auto_start,
            mouse_jitter_px: self.settings.mouse_jitter_px,
            usage_threshold_secs: policy.usage_threshold_secs,
            idle_timeout_secs: policy.idle_timeout_secs,
            rest_duration_secs: policy.rest_duration_secs,
            reminder_timeout_secs: policy.reminder_timeout_secs,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    pub device_id: String,
    pub sent_at: i64,
    pub last_input_at: Option<i64>,
    pub continuous_since: Option<i64>,
    pub reset_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub policy: SharedPolicy,
    pub intervals: Vec<UsageInterval>,
    pub reminders: Vec<ReminderRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireMessage {
    pub presence: Presence,
    pub policy: SharedPolicy,
    pub snapshot: Option<Snapshot>,
    pub live_reminder: Option<ReminderRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderView {
    pub id: String,
    pub opened_at: i64,
    pub deadline_at: i64,
    pub remaining_secs: u64,
    pub rest_duration_secs: u64,
    pub idle_secs: u64,
    pub all_devices_idle: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyStats {
    pub date: String,
    pub screen_seconds: i64,
    pub rested: u32,
    pub missed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiState {
    pub device_id: String,
    pub now: i64,
    pub monitoring: bool,
    pub monitor_error: Option<String>,
    pub sync_enabled: bool,
    pub grouped: bool,
    pub connected_devices: usize,
    pub group_cycle_since: Option<i64>,
    pub last_input_at: Option<i64>,
    pub next_reminder_at: Option<i64>,
    pub active_reminder: Option<ReminderView>,
    pub today: DailyStats,
    pub settings: SettingsInput,
}

pub fn group_scope(group_code: &str, device_id: &str) -> String {
    if group_code.is_empty() {
        format!("local:{device_id}")
    } else {
        format!("group:{}", group_fingerprint(group_code))
    }
}

pub fn group_fingerprint(group_code: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ScreenTimer group discovery v1\0");
    hasher.update(group_code.as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

pub fn reminder_id(scope: &str, continuous_since: i64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ScreenTimer reminder v1\0");
    hasher.update(scope.as_bytes());
    hasher.update((continuous_since / 1000).to_string().as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

pub fn now_millis() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn random_device_id() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("operating system randomness is required");
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reminder(status: ReminderStatus, updated_at: i64) -> ReminderRecord {
        ReminderRecord {
            id: "same".into(),
            opened_at: 1_000,
            deadline_at: 301_000,
            rest_duration_secs: 30,
            status,
            closed: false,
            closed_at: None,
            resolved_at: (status != ReminderStatus::Pending).then_some(updated_at),
            updated_at,
        }
    }

    #[test]
    fn settings_require_a_six_digit_group_code() {
        let mut settings = Store::default().settings_input();
        settings.group_code = "12a456".into();
        assert!(settings.validate().is_err());
        settings.group_code = "123456".into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn overlapping_interval_updates_keep_the_longest_coverage() {
        let mut left = UsageInterval {
            id: "interval".into(),
            device_id: "one".into(),
            started_at: 100,
            ended_at: 200,
            updated_at: 1,
        };
        left.merge(&UsageInterval {
            ended_at: 400,
            updated_at: 2,
            ..left.clone()
        });
        assert_eq!(left.started_at, 100);
        assert_eq!(left.ended_at, 400);
        assert_eq!(left.updated_at, 2);
    }

    #[test]
    fn reminder_merge_is_idempotent_and_keeps_manual_close() {
        let mut rested = reminder(ReminderStatus::Rested, 20);
        let mut closed = reminder(ReminderStatus::Pending, 10);
        closed.closed = true;
        closed.closed_at = Some(15);
        rested.merge(&closed);
        rested.merge(&closed);
        assert_eq!(rested.status, ReminderStatus::Rested);
        assert!(rested.closed);
        assert_eq!(rested.closed_at, Some(15));
    }

    #[test]
    fn partition_conflict_uses_conservative_missed_result() {
        let mut rested = reminder(ReminderStatus::Rested, 20);
        rested.merge(&reminder(ReminderStatus::Missed, 30));
        assert_eq!(rested.status, ReminderStatus::Missed);
    }

    #[test]
    fn reminder_ids_are_stable_across_devices() {
        assert_eq!(
            reminder_id("group:abc", 123_999),
            reminder_id("group:abc", 123_001)
        );
        assert_ne!(
            reminder_id("group:abc", 123_000),
            reminder_id("group:abc", 124_000)
        );
    }
}
