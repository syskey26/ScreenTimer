import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { closeReminder, getState } from "./api";
import {
  AlertIcon,
  BrandIcon,
  CheckCircleIcon,
  CloseIcon,
  DevicesIcon,
  EyeIcon,
  RefreshIcon,
} from "./icons";
import type { UiState } from "./types";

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

function RestRing({ progress, seconds, complete }: { progress: number; seconds: number; complete: boolean }) {
  const normalized = Math.min(1, Math.max(0, progress));
  return (
    <div className={`rest-ring ${complete ? "is-complete" : ""}`}>
      <svg viewBox="0 0 160 160" aria-hidden="true">
        <circle className="rest-ring-track" cx="80" cy="80" r="66" pathLength="100" />
        <circle
          className="rest-ring-value"
          cx="80"
          cy="80"
          r="66"
          pathLength="100"
          strokeDasharray="100"
          strokeDashoffset={100 - normalized * 100}
        />
      </svg>
      <div className="rest-ring-copy">
        {complete ? <CheckCircleIcon size={34} /> : <strong>{seconds}</strong>}
        <span>{complete ? "休息达标" : "秒后完成"}</span>
      </div>
    </div>
  );
}

export default function Reminder() {
  const [state, setState] = useState<UiState | null>(null);
  const [loading, setLoading] = useState(true);
  const [stateError, setStateError] = useState<string | null>(null);
  const [stateAttempt, setStateAttempt] = useState(0);
  const [closingId, setClosingId] = useState<string | null>(null);
  const [closeError, setCloseError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let receivedUpdate = false;
    let unlisten: (() => void) | undefined;

    setLoading(true);
    setStateError(null);

    getState()
      .then((nextState) => {
        if (!disposed && !receivedUpdate) {
          setState(nextState);
          setStateError(null);
        }
      })
      .catch((error: unknown) => {
        if (!disposed) setStateError(errorMessage(error));
      })
      .finally(() => {
        if (!disposed) setLoading(false);
      });

    listen<UiState>("state:update", (event) => {
      if (!disposed) {
        receivedUpdate = true;
        setState(event.payload);
        setStateError(null);
        setCloseError(null);
      }
    })
      .then((stopListening) => {
        if (disposed) stopListening();
        else unlisten = stopListening;
      })
      .catch((error: unknown) => {
        if (!disposed) setStateError(`实时更新连接失败：${errorMessage(error)}`);
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [stateAttempt]);

  async function handleClose(id: string) {
    setClosingId(id);
    setCloseError(null);
    try {
      await closeReminder(id);
    } catch (error) {
      setCloseError(errorMessage(error));
    } finally {
      setClosingId(null);
    }
  }

  if (loading && !state) {
    return (
      <main className="reminder-window reminder-state-screen">
        <div className="reminder-brand"><BrandIcon size={22} /><span>ScreenTimer</span></div>
        <span className="spinner" aria-hidden="true" />
        <p role="status">正在读取休息状态…</p>
      </main>
    );
  }

  if (!state) {
    return (
      <main className="reminder-window reminder-state-screen">
        <div className="reminder-error-icon"><AlertIcon size={26} /></div>
        <h1>暂时无法读取状态</h1>
        <p>{stateError ?? "请确认本机服务正在运行。"}</p>
        <button className="button button-secondary" type="button" onClick={() => setStateAttempt((value) => value + 1)}>
          <RefreshIcon size={17} />重新连接
        </button>
      </main>
    );
  }

  const reminder = state.activeReminder;
  if (!reminder) {
    return (
      <main className="reminder-window reminder-state-screen reminder-waiting">
        <div className="reminder-brand"><BrandIcon size={22} /><span>ScreenTimer</span></div>
        <div className="waiting-illustration"><EyeIcon size={32} /></div>
        <h1>现在无需休息</h1>
        <p>下一次提醒出现时，这里会显示全组休息进度。</p>
        <span className={`waiting-status ${state.monitoring ? "is-active" : ""}`}>
          <i />{state.monitoring ? "本机监测运行中" : "本机监测暂未运行"}
        </span>
        {stateError ? <span className="reminder-inline-error" role="alert">{stateError}</span> : null}
      </main>
    );
  }

  const duration = Math.max(1, reminder.restDurationSecs);
  const idleSeconds = Math.max(0, reminder.idleSecs);
  const restComplete = idleSeconds >= duration;
  const remainingRest = Math.max(0, Math.ceil(duration - idleSeconds));
  const closing = closingId === reminder.id;

  return (
    <main className="reminder-window">
      <header className="reminder-topbar">
        <div className="reminder-brand"><BrandIcon size={22} /><span>护眼休息</span></div>
        <button
          className="icon-button reminder-close"
          type="button"
          aria-label="关闭提醒，不影响后台休息判定"
          title="关闭提醒（不影响后台休息判定）"
          disabled={closing}
          onClick={() => void handleClose(reminder.id)}
        >
          {closing ? <span className="spinner spinner-small" /> : <CloseIcon size={19} />}
        </button>
      </header>

      {stateError ? <div className="reminder-inline-error reminder-state-error" role="alert">{stateError}</div> : null}

      <section className="reminder-content">
        <div className="reminder-kicker"><span />全组休息提醒</div>
        <h1>把目光交给远方</h1>
        <p className="reminder-intro">放松双眼，舒缓肩颈，让注意力也短暂透口气。</p>

        <RestRing progress={idleSeconds / duration} seconds={remainingRest} complete={restComplete} />

        <div className={`idle-status ${reminder.allDevicesIdle ? "is-idle" : ""}`} role="status">
          {reminder.allDevicesIdle ? <CheckCircleIcon size={21} /> : <DevicesIcon size={21} />}
          <div>
            <strong>{restComplete ? "本次休息已达标" : reminder.allDevicesIdle ? "全组设备已空闲" : "等待全组设备空闲"}</strong>
            <span>
              {restComplete
                ? "做得很好，可以按自己的节奏返回工作。"
                : reminder.allDevicesIdle
                  ? `已连续休息 ${Math.min(duration, Math.floor(idleSeconds))} 秒，继续保持。`
                  : "任一设备发生键鼠活动，都会中断组级连续休息。"}
            </span>
          </div>
        </div>
      </section>

      <footer className="reminder-footer">
        <div className="reminder-deadline">
          <span>提醒窗口剩余</span>
          <strong>{formatClock(reminder.remainingSecs)}</strong>
        </div>
        <div className="reminder-footer-meta">
          <span><DevicesIcon size={15} />{state.grouped ? `${state.connectedDevices} 台设备已连接` : "当前设备独立判定"}</span>
          <span>目标 {duration} 秒</span>
        </div>
        <p>关闭弹窗不会取消后台休息判定，窗口到期后将自动关闭。</p>
        {closeError ? <div className="form-message form-message-error" role="alert"><AlertIcon size={17} />{closeError}</div> : null}
      </footer>
    </main>
  );
}
