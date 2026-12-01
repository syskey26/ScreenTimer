import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { getHistory, getState, quitApp, updateSettings } from "./api";
import {
  AlertIcon,
  BrandIcon,
  CheckCircleIcon,
  ChevronIcon,
  DevicesIcon,
  EyeIcon,
  HistoryIcon,
  MissedIcon,
  MonitorIcon,
  PowerIcon,
  RefreshIcon,
  SettingsIcon,
  TodayIcon,
} from "./icons";
import type { DailyStats, SettingsInput, UiState } from "./types";

type View = "today" | "history" | "settings";

const viewCopy: Record<View, { title: string; description: string }> = {
  today: { title: "今日概览", description: "看见用眼节奏，也给双眼留一点空白。" },
  history: { title: "历史记录", description: "回顾近 30 天的屏幕时间与休息情况。" },
  settings: { title: "偏好设置", description: "调整护眼节奏，以及本机与分组协作方式。" },
};

function errorMessage(error: unknown) {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  if (typeof error === "object" && error !== null && "message" in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === "string") return message;
  }
  return "发生未知错误，请稍后重试。";
}

function formatClock(totalSeconds: number) {
  const safeSeconds = Math.max(0, Math.floor(Number.isFinite(totalSeconds) ? totalSeconds : 0));
  const hours = Math.floor(safeSeconds / 3600);
  const minutes = Math.floor((safeSeconds % 3600) / 60);
  const seconds = safeSeconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  }
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

function formatScreenTime(totalSeconds: number) {
  const safeSeconds = Math.max(0, Math.floor(Number.isFinite(totalSeconds) ? totalSeconds : 0));
  const hours = Math.floor(safeSeconds / 3600);
  const minutes = Math.floor((safeSeconds % 3600) / 60);
  if (hours > 0) return minutes > 0 ? `${hours} 小时 ${minutes} 分钟` : `${hours} 小时`;
  if (minutes > 0) return `${minutes} 分钟`;
  return `${safeSeconds} 秒`;
}

function formatAxisDuration(seconds: number) {
  if (seconds === 0) return "0";
  if (seconds >= 3600) return `${Number((seconds / 3600).toFixed(1))} 时`;
  if (seconds >= 60) return `${Math.round(seconds / 60)} 分`;
  return `${Math.round(seconds)} 秒`;
}

function formatDate(date: string, withWeekday = false) {
  return new Intl.DateTimeFormat("zh-CN", {
    month: "short",
    day: "numeric",
    ...(withWeekday ? { weekday: "short" as const } : {}),
  }).format(new Date(`${date}T00:00:00`));
}

function niceChartMaximum(value: number) {
  if (value <= 0) return 3600;
  const roughStep = value / 4;
  const magnitude = 10 ** Math.floor(Math.log10(roughStep));
  const normalized = roughStep / magnitude;
  const step = normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 5 ? 5 : 10;
  return step * magnitude * 4;
}

function LoadingState({ label = "正在读取数据…" }: { label?: string }) {
  return (
    <div className="state-message" role="status">
      <span className="spinner" aria-hidden="true" />
      <h2>{label}</h2>
      <p>请稍候，正在连接本机服务。</p>
    </div>
  );
}

function StateMessage({
  icon,
  title,
  description,
  action,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div className="state-message">
      <div className="state-message-icon">{icon}</div>
      <h2>{title}</h2>
      <p>{description}</p>
      {action}
    </div>
  );
}

function UsageRing({ progress }: { progress: number }) {
  const normalized = Math.min(1, Math.max(0, progress));
  return (
    <div className="usage-ring" aria-label={`本轮连续使用进度 ${Math.round(normalized * 100)}%`}>
      <svg viewBox="0 0 160 160" aria-hidden="true">
        <circle className="usage-ring-track" cx="80" cy="80" r="66" pathLength="100" />
        <circle
          className="usage-ring-value"
          cx="80"
          cy="80"
          r="66"
          pathLength="100"
          strokeDasharray="100"
          strokeDashoffset={100 - normalized * 100}
        />
      </svg>
      <div className="usage-ring-copy">
        <strong>{Math.round(normalized * 100)}%</strong>
        <span>本轮进度</span>
      </div>
    </div>
  );
}

function TodayView({ state, onOpenSettings }: { state: UiState; onOpenSettings: () => void }) {
  const threshold = Math.max(1, state.settings.usageThresholdSecs);
  const nextReminderSecs = state.nextReminderAt === null
    ? null
    : Math.max(0, Math.ceil((state.nextReminderAt - state.now) / 1000));
  const continuousSecs = state.groupCycleSince !== null
    ? Math.max(0, Math.floor((state.now - state.groupCycleSince) / 1000))
    : nextReminderSecs === null
      ? 0
      : Math.min(threshold, Math.max(0, threshold - nextReminderSecs));
  const reminder = state.activeReminder;
  const restTotal = state.today.rested + state.today.missed;
  const restRate = restTotal > 0 ? Math.round((state.today.rested / restTotal) * 100) : null;

  let syncTitle = "同步已关闭";
  let syncDescription = "当前仅在此设备上计时与保存记录。";
  let syncTone = "neutral";
  if (state.syncEnabled && !state.grouped) {
    syncTitle = "等待加入分组";
    syncDescription = "设置相同的 6 位数字分组码，即可与同组设备协作。";
  } else if (state.syncEnabled && state.grouped && state.connectedDevices > 0) {
    syncTitle = "同组设备已连接";
    syncDescription = `已连接 ${state.connectedDevices} 台设备，活动区间与历史记录会自动同步。`;
    syncTone = "online";
  } else if (state.syncEnabled && state.grouped) {
    syncTitle = "正在发现同组设备";
    syncDescription = "本机可独立工作，设备重连后会自动合并离线记录。";
  }

  return (
    <div className="view-stack">
      {state.monitorError ? (
        <div className="alert alert-error" role="alert">
          <AlertIcon size={22} />
          <div>
            <strong>键鼠监测出现问题</strong>
            <p>{state.monitorError}</p>
            <span>请检查系统监测权限，或重新启动应用后重试。</span>
          </div>
        </div>
      ) : !state.monitoring ? (
        <div className="alert alert-warning" role="status">
          <AlertIcon size={22} />
          <div>
            <strong>监测暂未运行</strong>
            <p>连续使用计时可能暂停，请检查应用状态与系统权限。</p>
          </div>
        </div>
      ) : null}

      <section className="focus-card" aria-labelledby="focus-title">
        <div className="focus-copy">
          <div className="focus-eyebrow">
            <span className={state.monitoring ? "live-dot" : "live-dot is-paused"} />
            {reminder ? "全组休息提醒进行中" : state.monitoring ? "正在守护你的双眼" : "监测已暂停"}
          </div>
          <h2 id="focus-title">{reminder ? "让目光暂时离开屏幕" : "距离下次休息"}</h2>
          <div className="focus-time">
            {reminder
              ? formatClock(reminder.remainingSecs)
              : nextReminderSecs !== null
                ? formatClock(nextReminderSecs)
                : "— —"}
          </div>
          <p className="focus-description">
            {reminder
              ? "窗口到期会自动关闭；手动关闭不会中断后台休息判定。"
              : nextReminderSecs !== null
                ? "到点后会与本组设备一起提醒，不会抢占你的当前焦点。"
                : "开始连续使用后，这里会显示下一次提醒倒计时。"}
          </p>
          <div className="focus-meta">
            <span>连续使用 <strong>{formatScreenTime(continuousSecs)}</strong></span>
            <span>每 {formatScreenTime(state.settings.usageThresholdSecs)} 提醒</span>
          </div>
        </div>
        <UsageRing progress={continuousSecs / threshold} />
      </section>

      <section className="stats-grid" aria-label="今日统计">
        <article className="stat-card">
          <div className="stat-icon stat-icon-brand"><EyeIcon size={22} /></div>
          <div className="stat-copy">
            <span>今日屏幕时间</span>
            <strong>{formatScreenTime(state.today.screenSeconds)}</strong>
            <small>同组重叠活动时间已合并</small>
          </div>
        </article>
        <article className="stat-card">
          <div className="stat-icon stat-icon-green"><CheckCircleIcon size={22} /></div>
          <div className="stat-copy">
            <span>正确休息</span>
            <strong>{state.today.rested}<em>次</em></strong>
            <small>全组同时空闲达到目标</small>
          </div>
        </article>
        <article className="stat-card">
          <div className="stat-icon stat-icon-amber"><MissedIcon size={22} /></div>
          <div className="stat-copy">
            <span>未休息</span>
            <strong>{state.today.missed}<em>次</em></strong>
            <small>提醒窗口内未完成休息</small>
          </div>
        </article>
      </section>

      <section className="today-detail-grid">
        <article className="panel sync-panel">
          <div className="panel-heading">
            <div>
              <span className="panel-kicker">设备协作</span>
              <h3>同步状态</h3>
            </div>
            <span className={`status-badge status-${syncTone}`}>
              <span />{syncTone === "online" ? "已连接" : state.syncEnabled ? "待连接" : "已关闭"}
            </span>
          </div>
          <div className="sync-summary">
            <div className="sync-icon"><DevicesIcon size={26} /></div>
            <div>
              <strong>{syncTitle}</strong>
              <p>{syncDescription}</p>
            </div>
          </div>
          <div className="device-row">
            <span>本机设备</span>
            <code title={state.deviceId}>{state.deviceId.slice(0, 12)}</code>
          </div>
          <button className="text-button" type="button" onClick={onOpenSettings}>
            管理分组与同步 <ChevronIcon size={16} />
          </button>
        </article>

        <article className="panel rhythm-panel">
          <div className="panel-heading">
            <div>
              <span className="panel-kicker">今日节奏</span>
              <h3>休息完成情况</h3>
            </div>
            <MonitorIcon size={22} />
          </div>
          <div className="rest-rate">
            <strong>{restRate === null ? "—" : `${restRate}%`}</strong>
            <span>{restRate === null ? "今天还没有已结算的提醒" : "提醒周期内完成了正确休息"}</span>
          </div>
          <div className="rest-rate-track" aria-hidden="true">
            <span style={{ width: `${restRate ?? 0}%` }} />
          </div>
          <div className="rest-rate-legend">
            <span><i className="legend-dot is-green" />正确 {state.today.rested} 次</span>
            <span><i className="legend-dot is-amber" />未休息 {state.today.missed} 次</span>
          </div>
          <p className="panel-note">关闭提醒不会取消休息判定；全组同时停止操作才会累计有效休息。</p>
        </article>
      </section>
    </div>
  );
}

function HistoryChart({ data }: { data: DailyStats[] }) {
  const width = 820;
  const height = 300;
  const padding = { top: 22, right: 22, bottom: 48, left: 64 };
  const innerWidth = width - padding.left - padding.right;
  const innerHeight = height - padding.top - padding.bottom;
  const baseline = padding.top + innerHeight;
  const maximum = niceChartMaximum(Math.max(...data.map((item) => item.screenSeconds)));
  const points = data.map((item, index) => ({
    item,
    x: data.length === 1
      ? padding.left + innerWidth / 2
      : padding.left + (index / (data.length - 1)) * innerWidth,
    y: padding.top + innerHeight - (Math.max(0, item.screenSeconds) / maximum) * innerHeight,
  }));
  const linePath = points.map((point, index) => `${index === 0 ? "M" : "L"} ${point.x} ${point.y}`).join(" ");
  const areaPath = points.length > 1
    ? `${linePath} L ${points[points.length - 1].x} ${baseline} L ${points[0].x} ${baseline} Z`
    : "";
  const labelEvery = Math.max(1, Math.ceil(data.length / 6));

  return (
    <div className="chart-scroll">
      <svg
        className="history-chart"
        viewBox={`0 0 ${width} ${height}`}
        role="img"
        aria-label="近 30 天每日屏幕使用时间折线图"
      >
        <defs>
          <linearGradient id="history-area-gradient" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" className="chart-gradient-start" />
            <stop offset="100%" className="chart-gradient-end" />
          </linearGradient>
        </defs>
        {Array.from({ length: 5 }, (_, index) => {
          const y = padding.top + (index / 4) * innerHeight;
          const value = maximum * (1 - index / 4);
          return (
            <g key={index}>
              <line className="chart-grid-line" x1={padding.left} x2={width - padding.right} y1={y} y2={y} />
              <text className="chart-axis-label" x={padding.left - 12} y={y + 4} textAnchor="end">
                {formatAxisDuration(value)}
              </text>
            </g>
          );
        })}
        {areaPath ? <path className="chart-area" d={areaPath} /> : null}
        {points.length > 1 ? <path className="chart-line" d={linePath} /> : null}
        {points.map((point, index) => (
          <g className="chart-point" key={point.item.date}>
            <circle className="chart-point-hit" cx={point.x} cy={point.y} r="12">
              <title>{`${point.item.date} · ${formatScreenTime(point.item.screenSeconds)}`}</title>
            </circle>
            <circle className="chart-point-dot" cx={point.x} cy={point.y} r="4" />
            {(index % labelEvery === 0 || index === data.length - 1) ? (
              <text className="chart-axis-label chart-date-label" x={point.x} y={height - 18} textAnchor="middle">
                {formatDate(point.item.date)}
              </text>
            ) : null}
          </g>
        ))}
      </svg>
    </div>
  );
}

function HistoryView({
  history,
  loading,
  error,
  onRetry,
}: {
  history: DailyStats[];
  loading: boolean;
  error: string | null;
  onRetry: () => void;
}) {
  const ordered = useMemo(
    () => [...history].sort((a, b) => a.date.localeCompare(b.date)),
    [history],
  );
  const totals = useMemo(
    () => history.reduce(
      (sum, item) => ({
        screenSeconds: sum.screenSeconds + item.screenSeconds,
        rested: sum.rested + item.rested,
        missed: sum.missed + item.missed,
      }),
      { screenSeconds: 0, rested: 0, missed: 0 },
    ),
    [history],
  );

  if (loading && history.length === 0) {
    return <div className="panel state-panel"><LoadingState label="正在整理历史记录…" /></div>;
  }

  if (error && history.length === 0) {
    return (
      <div className="panel state-panel">
        <StateMessage
          icon={<AlertIcon size={28} />}
          title="历史记录暂时无法读取"
          description={error}
          action={<button className="button button-secondary" type="button" onClick={onRetry}><RefreshIcon size={17} />重新加载</button>}
        />
      </div>
    );
  }

  if (history.length === 0) {
    return (
      <div className="panel state-panel">
        <StateMessage
          icon={<HistoryIcon size={30} />}
          title="近 30 天还没有记录"
          description="保持监测运行，每日屏幕时间与休息记录会自动出现在这里。"
        />
      </div>
    );
  }

  return (
    <div className="view-stack">
      {error ? (
        <div className="alert alert-error" role="alert">
          <AlertIcon size={21} />
          <div><strong>历史记录更新失败，当前显示上次读取的数据</strong><p>{error}</p></div>
          <button className="button button-small button-secondary" type="button" onClick={onRetry}>重试</button>
        </div>
      ) : null}
      {loading ? <div className="inline-notice" role="status"><span className="spinner spinner-small" />正在更新历史记录…</div> : null}

      <section className="stats-grid history-summary" aria-label="近 30 天汇总">
        <article className="stat-card">
          <div className="stat-icon stat-icon-brand"><EyeIcon size={22} /></div>
          <div className="stat-copy"><span>累计屏幕时间</span><strong>{formatScreenTime(totals.screenSeconds)}</strong><small>共 {history.length} 天有记录</small></div>
        </article>
        <article className="stat-card">
          <div className="stat-icon stat-icon-green"><CheckCircleIcon size={22} /></div>
          <div className="stat-copy"><span>正确休息</span><strong>{totals.rested}<em>次</em></strong><small>全组完成的有效休息</small></div>
        </article>
        <article className="stat-card">
          <div className="stat-icon stat-icon-amber"><MissedIcon size={22} /></div>
          <div className="stat-copy"><span>未休息</span><strong>{totals.missed}<em>次</em></strong><small>提醒后未达到休息目标</small></div>
        </article>
      </section>

      <section className="panel chart-panel">
        <div className="panel-heading chart-heading">
          <div><span className="panel-kicker">每日趋势</span><h3>屏幕使用时间</h3></div>
          <span className="chart-legend"><i />每日屏幕时间</span>
        </div>
        <HistoryChart data={ordered} />
      </section>

      <section className="panel history-table-panel">
        <div className="panel-heading">
          <div><span className="panel-kicker">每日明细</span><h3>日期与休息统计</h3></div>
          <span className="subtle-label">最近日期在前</span>
        </div>
        <div className="history-table-scroll">
          <table className="history-table">
            <caption className="sr-only">近 30 天每日屏幕时间、正确休息和未休息次数</caption>
            <thead><tr><th scope="col">日期</th><th scope="col">屏幕时间</th><th scope="col">正确休息</th><th scope="col">未休息</th></tr></thead>
            <tbody>
              {[...ordered].reverse().map((item) => (
                <tr key={item.date}>
                  <td><strong>{formatDate(item.date, true)}</strong><small>{item.date}</small></td>
                  <td>{formatScreenTime(item.screenSeconds)}</td>
                  <td><span className="count-badge count-rested">{item.rested} 次</span></td>
                  <td><span className="count-badge count-missed">{item.missed} 次</span></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}

function NumberField({
  id,
  label,
  description,
  value,
  unit,
  min,
  max,
  step = 1,
  onChange,
}: {
  id: string;
  label: string;
  description: string;
  value: number;
  unit: string;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
}) {
  return (
    <div className="form-field">
      <label htmlFor={id}>{label}</label>
      <p id={`${id}-description`}>{description}</p>
      <div className="input-with-unit">
        <input
          id={id}
          type="number"
          value={Number.isFinite(value) ? value : 0}
          min={min}
          max={max}
          step={step}
          aria-describedby={`${id}-description`}
          onChange={(event) => {
            const next = event.target.value === "" ? 0 : event.target.valueAsNumber;
            onChange(Number.isFinite(next) ? next : 0);
          }}
        />
        <span>{unit}</span>
      </div>
    </div>
  );
}

function SwitchField({
  id,
  title,
  description,
  checked,
  onChange,
}: {
  id: string;
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <div className="switch-field">
      <div><label htmlFor={id}>{title}</label><p id={`${id}-description`}>{description}</p></div>
      <input
        className="switch-input"
        id={id}
        type="checkbox"
        checked={checked}
        aria-describedby={`${id}-description`}
        onChange={(event) => onChange(event.target.checked)}
      />
    </div>
  );
}

function SettingsView({
  settings,
  onSaved,
}: {
  settings: SettingsInput;
  onSaved: (state: UiState) => void;
}) {
  const [draft, setDraft] = useState<SettingsInput>(settings);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [quitting, setQuitting] = useState(false);
  const [quitError, setQuitError] = useState<string | null>(null);

  useEffect(() => {
    if (!dirty) setDraft(settings);
  }, [dirty, settings]);

  function updateField<K extends keyof SettingsInput>(key: K, value: SettingsInput[K]) {
    setDraft((current) => ({ ...current, [key]: value }));
    setDirty(true);
    setSaveMessage(null);
    setSaveError(null);
  }

  const groupError = draft.groupCode !== "" && !/^\d{6}$/.test(draft.groupCode)
    ? "分组码需留空，或填写完整的 6 位数字。"
    : null;
  const timeError = !Number.isFinite(draft.usageThresholdSecs)
    || draft.usageThresholdSecs < 60
    || draft.usageThresholdSecs > 6 * 60 * 60
    ? "连续使用提醒时间需在 1 分钟到 6 小时之间。"
    : !Number.isFinite(draft.idleTimeoutSecs)
        || draft.idleTimeoutSecs < 10
        || draft.idleTimeoutSecs > 600
      ? "连续使用重置时间需在 10 秒到 10 分钟之间。"
      : !Number.isFinite(draft.restDurationSecs)
          || draft.restDurationSecs < 10
          || draft.restDurationSecs > 600
        ? "有效休息时长需在 10 秒到 10 分钟之间。"
        : !Number.isFinite(draft.reminderTimeoutSecs)
            || draft.reminderTimeoutSecs < 60
            || draft.reminderTimeoutSecs > 1800
          ? "提醒窗口保留时间需在 1 到 30 分钟之间。"
          : draft.restDurationSecs >= draft.reminderTimeoutSecs
            ? "有效休息时长必须短于提醒窗口保留时间。"
            : null;
  const mouseError = !Number.isFinite(draft.mouseJitterPx)
    || draft.mouseJitterPx < 0
    || draft.mouseJitterPx > 50
    ? "鼠标抖动阈值需在 0 到 50 像素之间。"
    : null;

  async function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (groupError || timeError || mouseError) {
      setSaveError(groupError ?? timeError ?? mouseError);
      setSaveMessage(null);
      return;
    }
    setSaving(true);
    setSaveError(null);
    setSaveMessage(null);
    const normalized: SettingsInput = {
      ...draft,
      usageThresholdSecs: Math.round(draft.usageThresholdSecs),
      idleTimeoutSecs: Math.round(draft.idleTimeoutSecs),
      restDurationSecs: Math.round(draft.restDurationSecs),
      reminderTimeoutSecs: Math.round(draft.reminderTimeoutSecs),
    };
    try {
      const nextState = await updateSettings(normalized);
      setDraft(nextState.settings);
      setDirty(false);
      setSaveMessage("设置已保存，同组计时策略将自动同步。");
      onSaved(nextState);
    } catch (error) {
      setSaveError(errorMessage(error));
    } finally {
      setSaving(false);
    }
  }

  async function handleQuit() {
    setQuitting(true);
    setQuitError(null);
    try {
      await quitApp();
    } catch (error) {
      setQuitError(errorMessage(error));
      setQuitting(false);
    }
  }

  return (
    <div className="view-stack settings-view">
      <form className="panel settings-form" onSubmit={handleSubmit} noValidate>
        <section className="settings-section">
          <div className="settings-section-heading">
            <div><h3>分组与同步</h3><p>让局域网内的同组设备共享同一份用眼节奏。</p></div>
          </div>
          <div className="form-grid">
            <div className="form-field form-field-full">
              <label htmlFor="group-code">6 位数字分组码</label>
              <p id="group-code-description">留空表示不加入分组；同组设备会合并重叠活动时间并同步历史。</p>
              <input
                className="group-code-input"
                id="group-code"
                type="text"
                inputMode="numeric"
                autoComplete="off"
                maxLength={6}
                placeholder="例如 208520"
                value={draft.groupCode}
                aria-describedby="group-code-description group-code-error"
                aria-invalid={groupError !== null}
                onChange={(event) => updateField("groupCode", event.target.value.trim())}
              />
              <span className="field-error" id="group-code-error">{groupError ?? ""}</span>
            </div>
          </div>
          <SwitchField
            id="sync-enabled"
            title="局域网同步"
            description="允许发现同组设备；断网时本机仍会独立计时和记录。"
            checked={draft.syncEnabled}
            onChange={(value) => updateField("syncEnabled", value)}
          />
        </section>

        <section className="settings-section">
          <div className="settings-section-heading">
            <div><h3>护眼节奏</h3><p>这些计时策略会在同组设备间同步，保证一致的提醒与休息判定。</p></div>
            <span className="section-badge"><DevicesIcon size={15} />同组同步</span>
          </div>
          <div className="form-grid">
            <NumberField
              id="usage-threshold"
              label="连续使用提醒时间"
              description="连续达到此时长后，在组内所有设备发出提醒。"
              value={Number((draft.usageThresholdSecs / 60).toFixed(2))}
              unit="分钟"
              min={1}
              max={360}
              step={0.5}
              onChange={(value) => updateField("usageThresholdSecs", Math.round(value * 60))}
            />
            <NumberField
              id="idle-timeout"
              label="连续使用重置时间"
              description="无操作达到此时长后，重新计算下一轮连续使用。"
              value={draft.idleTimeoutSecs}
              unit="秒"
              min={10}
              max={600}
              onChange={(value) => updateField("idleTimeoutSecs", value)}
            />
            <NumberField
              id="rest-duration"
              label="有效休息时长"
              description="全组设备需同时停止操作，连续达到此时长才记为正确休息。"
              value={draft.restDurationSecs}
              unit="秒"
              min={10}
              max={600}
              onChange={(value) => updateField("restDurationSecs", value)}
            />
            <NumberField
              id="reminder-timeout"
              label="提醒窗口保留时间"
              description="提醒出现后的休息判定时限，到期自动关闭并结算。"
              value={Number((draft.reminderTimeoutSecs / 60).toFixed(2))}
              unit="分钟"
              min={1}
              max={30}
              step={0.5}
              onChange={(value) => updateField("reminderTimeoutSecs", Math.round(value * 60))}
            />
          </div>
        </section>

        <section className="settings-section">
          <div className="settings-section-heading">
            <div><h3>本机偏好</h3><p>以下选项仅作用于当前设备，不会改变组内其他设备。</p></div>
            <span className="section-badge section-badge-local"><MonitorIcon size={15} />仅本机</span>
          </div>
          <SwitchField
            id="auto-start"
            title="开机自动启动"
            description="登录系统后自动运行 ScreenTimer，并持续在后台监测。"
            checked={draft.autoStart}
            onChange={(value) => updateField("autoStart", value)}
          />
          <div className="local-number-field">
            <NumberField
              id="mouse-jitter"
              label="鼠标抖动过滤阈值"
              description="小于该距离的指针移动会被忽略，避免硬件噪声被误计为操作。"
              value={draft.mouseJitterPx}
              unit="像素"
              min={0}
              max={50}
              step={0.5}
              onChange={(value) => updateField("mouseJitterPx", value)}
            />
          </div>
        </section>

        {saveError ? <div className="form-message form-message-error" role="alert"><AlertIcon size={18} />{saveError}</div> : null}
        {saveMessage ? <div className="form-message form-message-success" role="status"><CheckCircleIcon size={18} />{saveMessage}</div> : null}
        <div className="settings-actions">
          <button
            className="button button-ghost"
            type="button"
            disabled={!dirty || saving}
            onClick={() => {
              setDraft(settings);
              setDirty(false);
              setSaveError(null);
              setSaveMessage(null);
            }}
          >
            还原更改
          </button>
          <button className="button button-primary" type="submit" disabled={!dirty || saving}>
            {saving ? <span className="spinner spinner-small spinner-light" /> : <CheckCircleIcon size={18} />}
            {saving ? "正在保存…" : "保存设置"}
          </button>
        </div>
      </form>

      <section className="panel quit-panel">
        <div className="quit-icon"><PowerIcon size={22} /></div>
        <div className="quit-copy">
          <h3>彻底退出 ScreenTimer</h3>
          <p>退出后会停止监测与提醒；仅关闭主窗口不会退出后台服务。</p>
          {quitError ? <span className="field-error" role="alert">{quitError}</span> : null}
        </div>
        <button className="button button-danger" type="button" disabled={quitting} onClick={handleQuit}>
          {quitting ? <span className="spinner spinner-small" /> : <PowerIcon size={17} />}
          {quitting ? "正在退出…" : "彻底退出"}
        </button>
      </section>
    </div>
  );
}

export default function App() {
  const [view, setView] = useState<View>("today");
  const [state, setState] = useState<UiState | null>(null);
  const [stateLoading, setStateLoading] = useState(true);
  const [stateError, setStateError] = useState<string | null>(null);
  const [stateAttempt, setStateAttempt] = useState(0);
  const [history, setHistory] = useState<DailyStats[]>([]);
  const [historyLoading, setHistoryLoading] = useState(true);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [historyAttempt, setHistoryAttempt] = useState(0);

  useEffect(() => {
    let disposed = false;
    let receivedUpdate = false;
    let unlisten: (() => void) | undefined;

    setStateLoading(true);
    setStateError(null);

    getState()
      .then((nextState) => {
        if (!disposed && !receivedUpdate) {
          setState(nextState);
          setStateError(null);
        }
      })
      .catch((error: unknown) => {
        if (!disposed) setStateError(`无法读取应用状态：${errorMessage(error)}`);
      })
      .finally(() => {
        if (!disposed) setStateLoading(false);
      });

    listen<UiState>("state:update", (event) => {
      if (!disposed) {
        receivedUpdate = true;
        setState(event.payload);
        setStateError(null);
      }
    })
      .then((stopListening) => {
        if (disposed) stopListening();
        else unlisten = stopListening;
      })
      .catch((error: unknown) => {
        if (!disposed) setStateError(`实时状态连接失败：${errorMessage(error)}`);
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [stateAttempt]);

  useEffect(() => {
    if (view !== "history") return;
    let disposed = false;
    setHistoryLoading(true);
    setHistoryError(null);

    getHistory(30)
      .then((items) => {
        if (!disposed) setHistory(items);
      })
      .catch((error: unknown) => {
        if (!disposed) setHistoryError(errorMessage(error));
      })
      .finally(() => {
        if (!disposed) setHistoryLoading(false);
      });

    return () => {
      disposed = true;
    };
  }, [historyAttempt, view, state?.settings.groupCode]);

  const navigation = [
    { id: "today" as const, label: "今日", icon: <TodayIcon size={20} /> },
    { id: "history" as const, label: "历史", icon: <HistoryIcon size={20} /> },
    { id: "settings" as const, label: "设置", icon: <SettingsIcon size={20} /> },
  ];

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark"><BrandIcon size={27} /></div>
          <div className="brand-copy"><strong>ScreenTimer</strong><span>科学用眼，轻松一下</span></div>
        </div>
        <nav className="sidebar-nav" aria-label="主导航">
          <span className="nav-caption">工作台</span>
          {navigation.map((item) => (
            <button
              className={`nav-item ${view === item.id ? "is-active" : ""}`}
              type="button"
              key={item.id}
              aria-current={view === item.id ? "page" : undefined}
              aria-label={item.label}
              onClick={() => setView(item.id)}
            >
              {item.icon}<span>{item.label}</span>
            </button>
          ))}
        </nav>
        <div className="sidebar-spacer" />
        <div className="sidebar-device">
          <span className={`device-status-dot ${state?.monitoring ? "is-online" : ""}`} />
          <div className="sidebar-device-copy">
            <strong>{state?.monitoring ? "监测运行中" : "本机设备"}</strong>
            <span title={state?.deviceId}>{state ? state.deviceId.slice(0, 10) : "正在连接…"}</span>
          </div>
          <MonitorIcon size={18} />
        </div>
      </aside>

      <main className="main-content">
        <header className="view-header">
          <div><h1>{viewCopy[view].title}</h1><p>{viewCopy[view].description}</p></div>
          <div className={`monitor-pill ${state?.monitoring ? "is-active" : ""}`}>
            <span />{stateLoading && !state ? "正在连接" : state?.monitoring ? "监测中" : "监测未运行"}
          </div>
        </header>

        {stateError && state ? (
          <div className="alert alert-error state-update-alert" role="alert">
            <AlertIcon size={20} />
            <div><strong>状态可能不是最新</strong><p>{stateError}</p></div>
            <button className="button button-small button-secondary" type="button" onClick={() => setStateAttempt((value) => value + 1)}>重新连接</button>
          </div>
        ) : null}

        {stateLoading && !state ? <div className="panel state-panel"><LoadingState label="正在连接 ScreenTimer…" /></div> : null}
        {!stateLoading && !state ? (
          <div className="panel state-panel">
            <StateMessage
              icon={<AlertIcon size={28} />}
              title="暂时无法读取应用状态"
              description={stateError ?? "请确认本机服务正在运行，然后重试。"}
              action={<button className="button button-primary" type="button" onClick={() => setStateAttempt((value) => value + 1)}><RefreshIcon size={17} />重新连接</button>}
            />
          </div>
        ) : null}

        {state ? (
          <>
            {view === "today" ? <TodayView state={state} onOpenSettings={() => setView("settings")} /> : null}
            {view === "history" ? (
              <HistoryView
                history={history}
                loading={historyLoading}
                error={historyError}
                onRetry={() => setHistoryAttempt((value) => value + 1)}
              />
            ) : null}
            {view === "settings" ? <SettingsView settings={state.settings} onSaved={setState} /> : null}
          </>
        ) : null}
      </main>
    </div>
  );
}
