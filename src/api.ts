import { invoke } from "@tauri-apps/api/core";
import type { DailyStats, SettingsInput, UiState } from "./types";

export const getState = () => invoke<UiState>("get_state");
export const getHistory = (days: number) => invoke<DailyStats[]>("get_history", { days });
export const updateSettings = (settings: SettingsInput) =>
  invoke<UiState>("update_settings", { settings });
export const closeReminder = (id: string) => invoke<void>("close_reminder", { id });
export const quitApp = () => invoke<void>("quit_app");
