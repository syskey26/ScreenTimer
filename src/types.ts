export type ReminderStatus = "pending" | "rested" | "missed";

export interface SharedPolicy {
  usageThresholdSecs: number;
  idleTimeoutSecs: number;
  restDurationSecs: number;
  reminderTimeoutSecs: number;
  updatedAt: number;
}

export interface SettingsInput {
  groupCode: string;
  syncEnabled: boolean;
  autoStart: boolean;
  mouseJitterPx: number;
  usageThresholdSecs: number;
  idleTimeoutSecs: number;
  restDurationSecs: number;
  reminderTimeoutSecs: number;
}

export interface ReminderView {
  id: string;
  openedAt: number;
  deadlineAt: number;
  remainingSecs: number;
  restDurationSecs: number;
  idleSecs: number;
  allDevicesIdle: boolean;
}

export interface DailyStats {
  date: string;
  screenSeconds: number;
  rested: number;
  missed: number;
}

export interface UiState {
  deviceId: string;
  now: number;
  monitoring: boolean;
  monitorError: string | null;
  syncEnabled: boolean;
  grouped: boolean;
  connectedDevices: number;
  groupCycleSince: number | null;
  lastInputAt: number | null;
  nextReminderAt: number | null;
  activeReminder: ReminderView | null;
  today: DailyStats;
  settings: SettingsInput;
}
