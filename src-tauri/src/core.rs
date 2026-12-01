use crate::history;
use crate::model::{
    now_millis, reminder_id, DailyStats, GroupData, Presence, ReminderRecord, ReminderStatus,
    ReminderView, SettingsInput, SharedPolicy, Snapshot, Store, UiState, UsageInterval,
    WireMessage,
};
use crate::network::{self, NetworkHandle};
use crate::storage::Storage;
use crate::windows;
use rdev::{Event, EventType};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const PEER_TIMEOUT: Duration = Duration::from_secs(5);
const SAVE_INTERVAL: Duration = Duration::from_secs(2);
const MAX_CLOCK_SKEW_MS: i64 = 5_000;

#[derive(Debug)]
struct LiveState {
    last_input_at: Option<i64>,
    current_interval_id: Option<String>,
    continuous_since: Option<i64>,
    active_reminder_id: Option<String>,
    reset_at: i64,
    usage_reset_at: i64,
    last_mouse_position: Option<(f64, f64)>,
    handled_rest_resets: HashSet<String>,
    dirty: bool,
    last_save: Instant,
    quitting: bool,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            last_input_at: None,
            current_interval_id: None,
            continuous_since: None,
            active_reminder_id: None,
            reset_at: 0,
            usage_reset_at: 0,
            last_mouse_position: None,
            handled_rest_resets: HashSet::new(),
            dirty: false,
            last_save: Instant::now(),
            quitting: false,
        }
    }
}

#[derive(Debug)]
struct Inner {
    store: Store,
    live: LiveState,
}

#[derive(Debug, Clone)]
struct ObservedPresence {
    presence: Presence,
    received_at: Instant,
}

#[derive(Debug, Default)]
struct MonitorStatus {
    running: bool,
    error: Option<String>,
}

pub struct Core {
    storage: Storage,
    inner: Mutex<Inner>,
    peers: Mutex<HashMap<String, ObservedPresence>>,
    app: Mutex<Option<AppHandle>>,
    monitor: Mutex<MonitorStatus>,
    network: Mutex<Option<NetworkHandle>>,
}

impl Core {
    pub fn new(data_directory: &Path) -> Result<Arc<Self>, String> {
        let storage = Storage::new(data_directory)?;
        let mut store = storage.load()?;
        store.ensure_current_group();
        storage.save(&store)?;
        Ok(Arc::new(Self {
            storage,
            inner: Mutex::new(Inner {
                store,
                live: LiveState::default(),
            }),
            peers: Mutex::new(HashMap::new()),
            app: Mutex::new(None),
            monitor: Mutex::new(MonitorStatus::default()),
            network: Mutex::new(None),
        }))
    }

    pub fn start(self: &Arc<Self>, app: AppHandle) -> Result<(), String> {
        *lock(&self.app) = Some(app.clone());
        if crate::input::ensure_input_monitoring_permission() {
            lock(&self.monitor).running = true;
        } else {
            // 预检失败不阻止尝试启动：重新构建的二进制签名变化会让预检滞后，
            // 真实成败以事件 tap 的创建结果为准，失败时监听线程会覆盖此提示。
            let mut monitor = lock(&self.monitor);
            monitor.running = true;
            monitor.error = Some(
                "尚未获得“输入监控”权限。请在 macOS 系统设置 → 隐私与安全性 → 输入监控中允许 ScreenTimer，然后重启应用。"
                    .into(),
            );
        }
        let (ready_tx, ready_rx) = mpsc::channel();
        self.start_input_monitor(ready_tx);
        // tap 创建成功说明权限实际有效，清除预检留下的提示。
        if ready_rx.recv() == Ok(true) {
            lock(&self.monitor).error = None;
            self.emit_state();
        }
        if let Err(error) = self.restart_network() {
            // Discovery is optional: a mDNS/firewall failure must never prevent
            // the standalone timer from starting.
            eprintln!("ScreenTimer: 局域网同步启动失败，将继续单机运行：{error}");
        }

        let ticking_core = Arc::clone(self);
        thread::Builder::new()
            .name("screentimer-engine".into())
            .spawn(move || loop {
                ticking_core.tick();
                if lock(&ticking_core.inner).live.quitting {
                    break;
                }
                thread::sleep(Duration::from_millis(500));
            })
            .map_err(|error| format!("无法启动计时线程: {error}"))?;
        Ok(())
    }

    fn start_input_monitor(self: &Arc<Self>, ready: mpsc::Sender<bool>) {
        let listening_core = Arc::clone(self);
        if let Err(error) = thread::Builder::new()
            .name("screentimer-input".into())
            .spawn(move || {
                let callback_core = Arc::clone(&listening_core);
                let result = crate::input::listen_global_activity(
                    move |event| callback_core.handle_input_event(event),
                    ready,
                );
                let mut monitor = lock(&listening_core.monitor);
                monitor.running = false;
                monitor.error = match result {
                    Ok(()) => Some("全局键鼠监听已停止，请重新启动应用".into()),
                    Err(error) => Some(format!(
                        "无法监听全局键鼠活动：{error}。请检查系统输入监听/辅助功能权限。"
                    )),
                };
                drop(monitor);
                listening_core.emit_state();
            })
        {
            let mut monitor = lock(&self.monitor);
            monitor.running = false;
            monitor.error = Some(format!("无法启动键鼠监听线程: {error}"));
        }
    }

    fn handle_input_event(self: &Arc<Self>, event: Event) {
        let jitter = lock(&self.inner).store.settings.mouse_jitter_px;
        match event.event_type {
            EventType::MouseMove { x, y } => {
                let mut inner = lock(&self.inner);
                let significant =
                    is_significant_mouse_move(inner.live.last_mouse_position, (x, y), jitter);
                if significant {
                    // Keep the anchor stationary while filtering jitter so a
                    // series of small but deliberate moves eventually counts.
                    inner.live.last_mouse_position = Some((x, y));
                }
                drop(inner);
                if significant {
                    self.record_input();
                }
            }
            EventType::KeyPress(_)
            | EventType::KeyRelease(_)
            | EventType::ButtonPress(_)
            | EventType::ButtonRelease(_)
            | EventType::Wheel { .. } => self.record_input(),
        }
    }

    pub fn record_input(&self) {
        self.record_input_at(now_millis());
    }

    fn record_input_at(&self, now: i64) {
        let peers = self.fresh_presences();
        let mut inner = lock(&self.inner);
        let policy = inner
            .store
            .current_group()
            .map(|group| group.policy.clone())
            .unwrap_or_default();
        let previous_group_input = latest_group_input(&inner.live, &peers, now, i64::MIN);
        let scope = inner.store.scope();
        let device_id = inner.store.device_id.clone();
        let previous_local_input = inner.live.last_input_at;
        let starts_new_interval = previous_local_input
            .map(|previous| {
                now - previous > duration_millis(policy.idle_timeout_secs)
                    || previous < inner.live.usage_reset_at
            })
            .unwrap_or(true)
            || inner.live.current_interval_id.is_none();

        if starts_new_interval {
            let id = format!("{scope}:{device_id}:{now}");
            let interval = UsageInterval {
                id: id.clone(),
                device_id,
                started_at: now,
                ended_at: now,
                updated_at: now,
            };
            inner
                .store
                .ensure_current_group()
                .intervals
                .insert(id.clone(), interval);
            inner.live.current_interval_id = Some(id);
        } else if let Some(id) = inner.live.current_interval_id.clone() {
            if let Some(interval) = inner.store.ensure_current_group().intervals.get_mut(&id) {
                interval.ended_at = interval.ended_at.max(now);
                interval.updated_at = now;
            }
        }

        let should_start_cycle = inner.live.continuous_since.is_none()
            || previous_group_input
                .map(|previous| {
                    previous < inner.live.reset_at
                        || now - previous > duration_millis(policy.idle_timeout_secs)
                })
                .unwrap_or(true);
        if should_start_cycle {
            inner.live.continuous_since = Some(now);
        }
        inner.live.last_input_at = Some(now);
        inner.live.dirty = true;
        drop(inner);
        self.persist_if_due(false);
    }

    pub fn tick(&self) {
        self.tick_at(now_millis());
        self.persist_if_due(false);
        let state = self.ui_state(now_millis());
        self.publish_state(state, true);
    }

    fn tick_at(&self, now: i64) {
        let peers = self.fresh_presences();
        let mut inner = lock(&self.inner);
        let policy = inner
            .store
            .current_group()
            .map(|group| group.policy.clone())
            .unwrap_or_default();

        let peer_reset = peers
            .iter()
            .map(|peer| peer.presence.reset_at)
            .max()
            .unwrap_or(0);
        if peer_reset > inner.live.reset_at {
            inner.live.reset_at = peer_reset;
            inner.live.continuous_since = None;
            inner.live.active_reminder_id = None;
        }

        if let Some(id) = inner.live.active_reminder_id.clone() {
            let resolution = inner
                .store
                .current_group()
                .and_then(|group| group.reminders.get(&id))
                .filter(|record| record.status != ReminderStatus::Pending)
                .cloned();
            if let Some(record) = resolution {
                apply_resolution(&mut inner.live, &record);
            }
        }

        let reminder_input = latest_group_input(&inner.live, &peers, now, inner.live.reset_at);
        let expired: Vec<String> = inner
            .store
            .current_group()
            .map(|group| {
                group
                    .reminders
                    .values()
                    .filter(|record| {
                        record.status == ReminderStatus::Pending && record.deadline_at <= now
                    })
                    .map(|record| record.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut expired_active = None;
        for id in expired {
            let is_active = inner.live.active_reminder_id.as_deref() == Some(&id);
            if let Some(record) = inner.store.ensure_current_group().reminders.get_mut(&id) {
                let rest_reference = reminder_input
                    .unwrap_or(record.opened_at)
                    .max(record.opened_at);
                let rested_at = rest_reference + duration_millis(record.rest_duration_secs);
                if is_active && rested_at <= record.deadline_at {
                    record.status = ReminderStatus::Rested;
                    record.resolved_at = Some(rested_at);
                } else {
                    record.status = ReminderStatus::Missed;
                    record.resolved_at = Some(record.deadline_at);
                }
                record.updated_at = now;
                if is_active {
                    expired_active = Some(record.clone());
                }
                inner.live.dirty = true;
            }
        }
        if let Some(record) = expired_active {
            apply_resolution(&mut inner.live, &record);
        }

        let group_input = latest_group_input(&inner.live, &peers, now, inner.live.reset_at);
        let group_is_active = group_input
            .map(|last| now - last <= duration_millis(policy.idle_timeout_secs))
            .unwrap_or(false);
        if !group_is_active {
            inner.live.continuous_since = None;
        } else {
            let mut candidates: Vec<i64> = peers
                .iter()
                .filter(|peer| {
                    peer.presence
                        .last_input_at
                        .map(|last| {
                            last > inner.live.reset_at
                                && last <= now + MAX_CLOCK_SKEW_MS
                                && now - last <= duration_millis(policy.idle_timeout_secs)
                        })
                        .unwrap_or(false)
                })
                .filter_map(|peer| peer.presence.continuous_since)
                .collect();
            if let Some(existing) = inner.live.continuous_since {
                candidates.push(existing);
            }
            if let Some(last) = group_input {
                candidates.push(last);
            }
            inner.live.continuous_since = candidates.into_iter().min();
        }

        if inner.live.active_reminder_id.is_none() {
            let pending = inner.store.current_group().and_then(|group| {
                group
                    .reminders
                    .values()
                    .filter(|record| {
                        record.status == ReminderStatus::Pending && record.deadline_at > now
                    })
                    .max_by_key(|record| record.opened_at)
                    .cloned()
            });
            inner.live.active_reminder_id = pending.map(|record| record.id);
        }

        let should_open = inner.live.active_reminder_id.is_none()
            && inner
                .live
                .continuous_since
                .map(|since| now - since >= duration_millis(policy.usage_threshold_secs))
                .unwrap_or(false);
        if should_open {
            let since = inner.live.continuous_since.expect("checked above");
            let scope = inner.store.scope();
            let id = reminder_id(&scope, since);
            let opened_at = since + duration_millis(policy.usage_threshold_secs);
            let record = ReminderRecord {
                id: id.clone(),
                opened_at,
                deadline_at: opened_at + duration_millis(policy.reminder_timeout_secs),
                rest_duration_secs: policy.rest_duration_secs,
                status: ReminderStatus::Pending,
                closed: false,
                closed_at: None,
                resolved_at: None,
                updated_at: now,
            };
            inner
                .store
                .ensure_current_group()
                .reminders
                .insert(id.clone(), record);
            inner.live.active_reminder_id = Some(id);
            inner.live.dirty = true;
        }

        if let Some(id) = inner.live.active_reminder_id.clone() {
            let record = inner
                .store
                .current_group()
                .and_then(|group| group.reminders.get(&id))
                .cloned();
            if let Some(mut record) = record {
                let rest_reference = group_input
                    .unwrap_or(record.opened_at)
                    .max(record.opened_at);
                let rested = now - rest_reference >= duration_millis(record.rest_duration_secs);
                if rested {
                    record.status = ReminderStatus::Rested;
                    record.resolved_at = Some(now);
                    record.updated_at = now;
                    inner
                        .store
                        .ensure_current_group()
                        .reminders
                        .insert(record.id.clone(), record.clone());
                    inner.live.dirty = true;
                    apply_resolution(&mut inner.live, &record);
                }
            }
        }
        // Presence is ephemeral; only actual store changes mark the state dirty.
    }

    pub fn close_reminder(&self, id: &str) -> Result<(), String> {
        self.close_reminder_at(id, now_millis())
    }

    fn close_reminder_at(&self, id: &str, now: i64) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        let record = inner
            .store
            .ensure_current_group()
            .reminders
            .get_mut(id)
            .ok_or("提醒已结束或不存在")?;
        if !record.closed {
            record.closed = true;
            record.closed_at = Some(now);
            record.updated_at = now;
            inner.live.dirty = true;
            self.storage.save(&inner.store)?;
            inner.live.dirty = false;
            inner.live.last_save = Instant::now();
        }
        drop(inner);
        self.emit_state();
        Ok(())
    }

    pub fn update_settings(self: &Arc<Self>, settings: SettingsInput) -> Result<UiState, String> {
        settings.validate()?;
        let group_changed;
        let network_changed;
        {
            let mut inner = lock(&self.inner);
            group_changed = inner.store.settings.group_code != settings.group_code;
            network_changed =
                group_changed || inner.store.settings.sync_enabled != settings.sync_enabled;
            inner.store.settings.group_code = settings.group_code;
            inner.store.settings.sync_enabled = settings.sync_enabled;
            inner.store.settings.auto_start = settings.auto_start;
            inner.store.settings.mouse_jitter_px = settings.mouse_jitter_px;

            let old_policy = inner
                .store
                .current_group()
                .map(|group| group.policy.clone())
                .unwrap_or_default();
            if group_changed {
                inner.live = LiveState::default();
                let scope = inner.store.scope();
                inner
                    .store
                    .groups
                    .entry(scope)
                    .or_insert_with(|| GroupData {
                        policy: SharedPolicy {
                            // Never carry another scope's timestamp into a
                            // newly joined group's policy election.
                            updated_at: 0,
                            ..old_policy.clone()
                        },
                        ..GroupData::default()
                    });
            }
            let new_policy = SharedPolicy {
                usage_threshold_secs: settings.usage_threshold_secs,
                idle_timeout_secs: settings.idle_timeout_secs,
                rest_duration_secs: settings.rest_duration_secs,
                reminder_timeout_secs: settings.reminder_timeout_secs,
                updated_at: inner
                    .store
                    .current_group()
                    .map(|group| group.policy.updated_at)
                    .unwrap_or(0),
            };
            let policy_changed = inner
                .store
                .current_group()
                .map(|group| {
                    let policy = &group.policy;
                    policy.usage_threshold_secs != new_policy.usage_threshold_secs
                        || policy.idle_timeout_secs != new_policy.idle_timeout_secs
                        || policy.rest_duration_secs != new_policy.rest_duration_secs
                        || policy.reminder_timeout_secs != new_policy.reminder_timeout_secs
                })
                .unwrap_or(true);
            if policy_changed {
                inner.store.ensure_current_group().policy = SharedPolicy {
                    updated_at: now_millis(),
                    ..new_policy
                };
            }
            self.storage.save(&inner.store)?;
            inner.live.dirty = false;
            inner.live.last_save = Instant::now();
        }
        if group_changed {
            lock(&self.peers).clear();
        }
        if network_changed {
            if let Err(error) = self.restart_network() {
                eprintln!("ScreenTimer: 设置已保存，但局域网同步重启失败：{error}");
            }
        }
        self.emit_state();
        Ok(self.ui_state(now_millis()))
    }

    pub fn ui_state(&self, now: i64) -> UiState {
        let peers = self.fresh_presences();
        let inner = lock(&self.inner);
        let monitor = lock(&self.monitor);
        let policy = inner
            .store
            .current_group()
            .map(|group| group.policy.clone())
            .unwrap_or_default();
        let group_input = latest_group_input(&inner.live, &peers, now, inner.live.reset_at);
        let active_reminder = inner
            .live
            .active_reminder_id
            .as_ref()
            .and_then(|id| inner.store.current_group()?.reminders.get(id))
            .filter(|record| {
                record.status == ReminderStatus::Pending
                    && !record.closed
                    && record.deadline_at > now
            })
            .map(|record| reminder_view(record, group_input, now));
        let next_reminder_at = if active_reminder.is_some() {
            None
        } else {
            inner
                .live
                .continuous_since
                .map(|since| since + duration_millis(policy.usage_threshold_secs))
        };
        UiState {
            device_id: inner.store.device_id.clone(),
            now,
            monitoring: monitor.running,
            monitor_error: monitor.error.clone(),
            sync_enabled: inner.store.settings.sync_enabled,
            grouped: !inner.store.settings.group_code.is_empty(),
            connected_devices: peers.len(),
            group_cycle_since: inner.live.continuous_since,
            last_input_at: inner.live.last_input_at,
            next_reminder_at,
            active_reminder,
            today: history::today(inner.store.current_group()),
            settings: inner.store.settings_input(),
        }
    }

    pub fn get_history(&self, days: u32) -> Vec<DailyStats> {
        let inner = lock(&self.inner);
        history::recent(inner.store.current_group(), days)
    }

    pub fn device_id(&self) -> String {
        lock(&self.inner).store.device_id.clone()
    }

    pub fn group_code(&self) -> String {
        lock(&self.inner).store.settings.group_code.clone()
    }

    pub fn wire_message(&self, include_snapshot: bool) -> WireMessage {
        let now = now_millis();
        let inner = lock(&self.inner);
        let group = inner.store.current_group();
        let policy = group.map(|group| group.policy.clone()).unwrap_or_default();
        let snapshot = include_snapshot.then(|| Snapshot {
            policy: policy.clone(),
            intervals: group
                .map(|group| group.intervals.values().cloned().collect())
                .unwrap_or_default(),
            reminders: group
                .map(|group| group.reminders.values().cloned().collect())
                .unwrap_or_default(),
        });
        let live_reminder = group.and_then(|group| {
            inner
                .live
                .active_reminder_id
                .as_ref()
                .and_then(|id| group.reminders.get(id))
                .or_else(|| {
                    group
                        .reminders
                        .values()
                        .max_by_key(|record| record.opened_at)
                })
                .cloned()
        });
        WireMessage {
            presence: Presence {
                device_id: inner.store.device_id.clone(),
                sent_at: now,
                last_input_at: inner.live.last_input_at,
                continuous_since: inner.live.continuous_since,
                reset_at: inner.live.reset_at,
            },
            policy,
            snapshot,
            live_reminder,
        }
    }

    pub fn merge_wire_message(&self, message: WireMessage) {
        if message.presence.device_id.is_empty() || message.presence.device_id == self.device_id() {
            return;
        }
        {
            let mut peers = lock(&self.peers);
            let is_newer = peers
                .get(&message.presence.device_id)
                .map(|current| message.presence.sent_at >= current.presence.sent_at)
                .unwrap_or(true);
            if is_newer {
                peers.insert(
                    message.presence.device_id.clone(),
                    ObservedPresence {
                        presence: message.presence,
                        received_at: Instant::now(),
                    },
                );
            }
        }
        let mut inner = lock(&self.inner);
        let mut changed = false;
        let mut newest_policy = message.policy;
        if let Some(snapshot) = &message.snapshot {
            if snapshot.policy.updated_at > newest_policy.updated_at {
                newest_policy = snapshot.policy.clone();
            }
        }
        if newest_policy.updated_at
            > inner
                .store
                .current_group()
                .map(|group| group.policy.updated_at)
                .unwrap_or(0)
        {
            inner.store.ensure_current_group().policy = newest_policy;
            changed = true;
        }
        if let Some(snapshot) = message.snapshot {
            changed |= merge_snapshot(inner.store.ensure_current_group(), snapshot);
        }
        if let Some(reminder) = message.live_reminder {
            changed |= merge_reminder(inner.store.ensure_current_group(), reminder);
        }
        inner.live.dirty |= changed;
    }

    fn fresh_presences(&self) -> Vec<ObservedPresence> {
        let mut peers = lock(&self.peers);
        // Transport freshness uses a monotonic local clock. Device wall-clock
        // timestamps are validated separately before they affect activity.
        peers.retain(|_, peer| peer.received_at.elapsed() <= PEER_TIMEOUT);
        peers.values().cloned().collect()
    }

    fn persist_if_due(&self, force: bool) {
        let mut inner = lock(&self.inner);
        if !inner.live.dirty || (!force && inner.live.last_save.elapsed() < SAVE_INTERVAL) {
            return;
        }
        if let Err(error) = self.storage.save(&inner.store) {
            eprintln!("ScreenTimer: 保存本地数据失败：{error}");
        } else {
            inner.live.dirty = false;
        }
        inner.live.last_save = Instant::now();
    }

    fn emit_state(&self) {
        self.publish_state(self.ui_state(now_millis()), false);
    }

    fn publish_state(&self, state: UiState, sync_window: bool) {
        let app = lock(&self.app).clone();
        if let Some(app) = app {
            if sync_window {
                windows::sync_reminder_window(&app, state.active_reminder.is_some());
            }
            if let Err(error) = app.emit("state:update", &state) {
                eprintln!("ScreenTimer: 发送界面状态失败：{error}");
            }
        }
    }

    fn restart_network(self: &Arc<Self>) -> Result<(), String> {
        if let Some(handle) = lock(&self.network).take() {
            handle.stop();
        }
        let (enabled, grouped) = {
            let inner = lock(&self.inner);
            (
                inner.store.settings.sync_enabled,
                !inner.store.settings.group_code.is_empty(),
            )
        };
        if enabled && grouped {
            let handle = network::start(Arc::clone(self))?;
            *lock(&self.network) = Some(handle);
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        lock(&self.inner).live.quitting = true;
        if let Some(handle) = lock(&self.network).take() {
            handle.stop();
        }
        self.persist_if_due(true);
    }
}

fn apply_resolution(live: &mut LiveState, record: &ReminderRecord) {
    let resolved_at = record.resolved_at.unwrap_or(record.deadline_at);
    live.reset_at = live.reset_at.max(resolved_at);
    live.continuous_since = None;
    live.active_reminder_id = None;
    if record.status == ReminderStatus::Rested && live.handled_rest_resets.insert(record.id.clone())
    {
        live.usage_reset_at = live.usage_reset_at.max(resolved_at);
        live.current_interval_id = None;
    }
}

fn latest_group_input(
    live: &LiveState,
    peers: &[ObservedPresence],
    now: i64,
    reset_at: i64,
) -> Option<i64> {
    live.last_input_at
        .into_iter()
        .chain(peers.iter().filter_map(|peer| peer.presence.last_input_at))
        .filter(|timestamp| *timestamp > reset_at && *timestamp <= now + MAX_CLOCK_SKEW_MS)
        .max()
}

fn reminder_view(record: &ReminderRecord, group_input: Option<i64>, now: i64) -> ReminderView {
    let rest_reference = group_input
        .unwrap_or(record.opened_at)
        .max(record.opened_at);
    let idle_secs = ((now - rest_reference).max(0) / 1000) as u64;
    ReminderView {
        id: record.id.clone(),
        opened_at: record.opened_at,
        deadline_at: record.deadline_at,
        remaining_secs: ((record.deadline_at - now).max(0) / 1000) as u64,
        rest_duration_secs: record.rest_duration_secs,
        idle_secs,
        all_devices_idle: now > rest_reference,
    }
}

fn merge_snapshot(group: &mut GroupData, snapshot: Snapshot) -> bool {
    let mut changed = false;
    if snapshot.policy.updated_at > group.policy.updated_at {
        group.policy = snapshot.policy;
        changed = true;
    }
    for interval in snapshot.intervals {
        if let Some(existing) = group.intervals.get_mut(&interval.id) {
            if existing != &interval {
                existing.merge(&interval);
                changed = true;
            }
        } else {
            group.intervals.insert(interval.id.clone(), interval);
            changed = true;
        }
    }
    for reminder in snapshot.reminders {
        changed |= merge_reminder(group, reminder);
    }
    changed
}

fn merge_reminder(group: &mut GroupData, reminder: ReminderRecord) -> bool {
    if let Some(existing) = group.reminders.get_mut(&reminder.id) {
        if existing == &reminder {
            return false;
        }
        existing.merge(&reminder);
    } else {
        group.reminders.insert(reminder.id.clone(), reminder);
    }
    true
}

fn is_significant_mouse_move(
    previous: Option<(f64, f64)>,
    current: (f64, f64),
    jitter: f64,
) -> bool {
    previous
        .map(|(old_x, old_y)| {
            let distance = ((current.0 - old_x).powi(2) + (current.1 - old_y).powi(2)).sqrt();
            distance > 0.0 && distance >= jitter
        })
        .unwrap_or(true)
}

fn duration_millis(seconds: u64) -> i64 {
    i64::try_from(seconds.saturating_mul(1000)).unwrap_or(i64::MAX)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core_with_policy(
        usage: u64,
        idle: u64,
        rest: u64,
        timeout: u64,
    ) -> (tempfile::TempDir, Arc<Core>) {
        let directory = tempfile::tempdir().expect("tempdir");
        let core = Core::new(directory.path()).expect("core");
        {
            let mut inner = lock(&core.inner);
            inner.store.ensure_current_group().policy = SharedPolicy {
                usage_threshold_secs: usage,
                idle_timeout_secs: idle,
                rest_duration_secs: rest,
                reminder_timeout_secs: timeout,
                updated_at: 1,
            };
        }
        (directory, core)
    }

    fn active(core: &Core) -> ReminderRecord {
        let inner = lock(&core.inner);
        let id = inner
            .live
            .active_reminder_id
            .clone()
            .expect("active reminder");
        inner
            .store
            .current_group()
            .expect("group")
            .reminders
            .get(&id)
            .expect("record")
            .clone()
    }

    #[test]
    fn mouse_jitter_uses_a_stable_anchor() {
        let anchor = Some((100.0, 100.0));
        assert!(!is_significant_mouse_move(anchor, (101.0, 101.0), 4.0));
        assert!(is_significant_mouse_move(anchor, (104.0, 100.0), 4.0));
        assert!(is_significant_mouse_move(None, (0.0, 0.0), 4.0));
        assert!(!is_significant_mouse_move(anchor, (100.0, 100.0), 0.0));
    }

    #[test]
    fn idle_timeout_resets_continuous_usage() {
        let (_directory, core) = core_with_policy(1_800, 60, 30, 300);
        core.record_input_at(10_000);
        core.tick_at(20_000);
        assert_eq!(lock(&core.inner).live.continuous_since, Some(10_000));
        core.tick_at(71_000);
        assert_eq!(lock(&core.inner).live.continuous_since, None);
        core.record_input_at(72_000);
        assert_eq!(lock(&core.inner).live.continuous_since, Some(72_000));
    }

    #[test]
    fn valid_rest_resolves_and_resets_the_cycle() {
        let (_directory, core) = core_with_policy(60, 60, 30, 300);
        core.record_input_at(1_000);
        core.tick_at(61_000);
        assert_eq!(active(&core).status, ReminderStatus::Pending);
        core.tick_at(91_000);
        let inner = lock(&core.inner);
        assert!(inner.live.active_reminder_id.is_none());
        assert_eq!(inner.live.continuous_since, None);
        assert_eq!(
            inner
                .store
                .current_group()
                .unwrap()
                .reminders
                .values()
                .next()
                .unwrap()
                .status,
            ReminderStatus::Rested
        );
    }

    #[test]
    fn manual_close_does_not_cancel_rest_detection() {
        let (_directory, core) = core_with_policy(60, 60, 30, 300);
        core.record_input_at(1_000);
        core.tick_at(61_000);
        let id = active(&core).id;
        core.close_reminder_at(&id, 62_000).expect("close");
        core.tick_at(91_000);
        let inner = lock(&core.inner);
        let record = inner
            .store
            .current_group()
            .unwrap()
            .reminders
            .get(&id)
            .unwrap();
        assert!(record.closed);
        assert_eq!(record.status, ReminderStatus::Rested);
    }

    #[test]
    fn rest_completed_before_a_delayed_deadline_tick_is_preserved() {
        let (_directory, core) = core_with_policy(60, 600, 30, 120);
        core.record_input_at(1_000);
        core.tick_at(61_000);
        core.record_input_at(140_000);
        core.tick_at(200_000);
        let inner = lock(&core.inner);
        let record = inner
            .store
            .current_group()
            .unwrap()
            .reminders
            .values()
            .next()
            .unwrap();
        assert_eq!(record.status, ReminderStatus::Rested);
        assert_eq!(record.resolved_at, Some(170_000));
    }

    #[test]
    fn missed_reminder_starts_a_new_cycle_after_resolution() {
        let (_directory, core) = core_with_policy(60, 60, 30, 300);
        core.record_input_at(1_000);
        core.tick_at(61_000);
        core.record_input_at(350_000);
        core.tick_at(361_000);
        let inner = lock(&core.inner);
        let record = inner
            .store
            .current_group()
            .unwrap()
            .reminders
            .values()
            .next()
            .unwrap();
        assert_eq!(record.status, ReminderStatus::Missed);
        assert!(inner.live.continuous_since.is_none());
        drop(inner);
        core.record_input_at(361_001);
        assert_eq!(lock(&core.inner).live.continuous_since, Some(361_001));
    }

    #[test]
    fn remote_activity_prevents_group_rest() {
        let (_directory, core) = core_with_policy(60, 60, 30, 300);
        core.record_input_at(1_000);
        core.tick_at(61_000);
        core.merge_wire_message(WireMessage {
            presence: Presence {
                device_id: "other".into(),
                sent_at: now_millis(),
                last_input_at: Some(81_000),
                continuous_since: Some(1_000),
                reset_at: 0,
            },
            policy: SharedPolicy::default(),
            snapshot: None,
            live_reminder: None,
        });
        core.tick_at(91_000);
        assert_eq!(active(&core).status, ReminderStatus::Pending);
    }

    #[test]
    fn snapshot_merging_is_idempotent() {
        let (_directory, _core) = core_with_policy(1_800, 60, 30, 300);
        let snapshot = Snapshot {
            policy: SharedPolicy::default(),
            intervals: vec![
                UsageInterval {
                    id: "a".into(),
                    device_id: "a".into(),
                    started_at: 0,
                    ended_at: 600_000,
                    updated_at: 1,
                },
                UsageInterval {
                    id: "b".into(),
                    device_id: "b".into(),
                    started_at: 0,
                    ended_at: 600_000,
                    updated_at: 1,
                },
            ],
            reminders: vec![],
        };
        let mut group = GroupData::default();
        merge_snapshot(&mut group, snapshot.clone());
        merge_snapshot(&mut group, snapshot);
        assert_eq!(group.intervals.len(), 2);
        assert_eq!(group.intervals.get("a").unwrap().ended_at, 600_000);
    }
}
