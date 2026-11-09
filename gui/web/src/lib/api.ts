import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/* Shapes returned by the Rust commands (gui/src-tauri/src). */

export type CableHealth = "not_installed" | "disabled" | "ready";
export type VirtualInput = { physical?: string[]; can_set_default?: boolean; cables: string[]; inactive_cables: string[]; health: CableHealth; cable_is_default: boolean; default_output: string | null };
export type Device = { index: number; name: string; is_default: boolean; detail: string; is_cable: boolean };
export type Level = {
  name: string; gain_pct: number; muted: boolean; delay_ms: number; detail: string;
  gain: number; peak: number; db: number | null; underruns: number; rate_converted: boolean;
};
export type Status = {
  running: boolean; source_name: string | null; source_detail: string | null; latency_ms: number | null;
  source_peak: number; source_db: number | null; fault: string | null; state: string; wanted: boolean;
  dropped: number; gaps: number; levels: Level[];
};
export type Eq = {
  enabled: boolean; preamp_db: number; gains_db: number[];
  clarity: number; ambience: number; surround: number; dynamic_boost: number; bass_boost: number; rotation: number;
  auto_headroom: boolean;
};
export type TargetSetting = { gain: number; muted: boolean; delay_ms: number; eq?: Eq };
export type Settings = {
  source: string | null; targets: string[]; latency_ms: number;
  start_with_windows: boolean; auto_mirror: boolean; start_hidden: boolean;
  theme: string; eq: Eq; eq_presets: Record<string, Eq>; onboarded: boolean;
  target_settings: Record<string, TargetSetting>; check_updates: boolean; auto_attach: boolean;
  toggle_hotkey: string; page_hotkeys: Record<string, string>;
  profiles: AudioProfile[]; active_profile: string | null; auto_profiles: boolean;
  previous_default_output?: string | null; setup_pending?: boolean;
};
export type AudioProfile = { name: string; icon: string; source: string | null; targets: string[]; eq: Eq; apps: string[] };
export type Stats = { uptime: string; memory_mb: number; cpu_percent: number; version: string };
export type LogEvent = { at: string; kind: string; text: string };

export type Action =
  | { kind: "key"; key: string; ctrl?: boolean; shift?: boolean; alt?: boolean; win?: boolean }
  | { kind: "text"; text: string }
  | { kind: "block" };
export type Remap = { from: string; to: Action; on_double: Action | null; enabled: boolean };
export type Layer = { name: string; trigger: string; tap_sends_original: boolean; tap_action: Action | null; remaps: Remap[]; enabled: boolean };
export type Profile = { name: string; apps: string[]; remaps: Remap[]; layers: Layer[]; enabled: boolean };
export type KeyConfig = { enabled: boolean; profiles: Profile[]; double_tap_ms: number };
export type KeysStatus = {
  running: boolean; foreground: string | null; profile: string | null; layers: string[];
  remapped: number; pressed: string[]; seen: number; rehooks: number;
};

export type CursorRole = { key: string; name: string; detail: string; path: string; file: string; available: boolean };
export type CursorScheme = {
  name: string; source: "user" | "windows"; active: boolean; defined: number; available: number;
  missing: string[]; healthy: boolean; removable?: boolean; roles: CursorRole[];
};
export type CursorLibrary = { active: string; schemes: CursorScheme[]; snapshots: number; snapshot_dir: string };

export type Asset = { name: string; url: string; size_mb: number; size: number; sha256: string | null };
export type Release = { tag: string; version: string; name: string; url: string; published: string; download: Asset | null };
export type UpdateProgress = { stage: "downloading" | "verifying" | "ready" | "installing" | "error"; version: string | null; received: number; total: number; error: string | null };
export type UpdateCheck = { current: string; latest: Release | null; newer: boolean; at: string };

export type AddonView = {
  id: string; name: string; description: string; icon: string;
  installed: string | null; latest: string | null; update: boolean; enabled: boolean; running: boolean; size_mb: number | null;
};

export type RoomsState = {
  can_host: boolean;
  hosting: { room: string; receivers: unknown[] } | null;
  listening: { room: string; state: string; muted: boolean; device: string } | null;
};

export type QuickSetupOutcome = "done" | "restart" | "declined" | "failed";
export type QuickSetupResult = {
  outcome: QuickSetupOutcome | null; message: string; cable: string | null; targets: string[];
  default_note: string | null; single_output: boolean;
};
export type QuickSetupProgress = { step: string; detail: string };

/* Commands. Argument names are camelCase on this side; Tauri maps them. */

const call = <T>(cmd: string, args?: Record<string, unknown>) => invoke<T>(cmd, args);

export const api = {
  listDevices: () => call<Device[]>("list_devices"),
  status: () => call<Status>("status"),
  start: (source: string, targets: { name: string; gain: number }[], latencyMs: number) =>
    call("start", { req: { source, targets, latency_ms: latencyMs } }),
  stop: () => call<void>("stop"),
  addTarget: (name: string) => call("add_target", { name }),
  removeTarget: (name: string) => call<void>("remove_target", { name }),
  setTargetConfig: (name: string, c: { gain?: number; muted?: boolean; delayMs?: number }) =>
    call<void>("set_target_config", { name, gain: c.gain ?? null, muted: c.muted ?? null, delayMs: c.delayMs ?? null }),

  getSettings: () => call<Settings>("get_settings"),
  setSettings: (s: Pick<Settings, "start_with_windows" | "auto_mirror" | "start_hidden" | "check_updates" | "auto_attach">) =>
    call<Settings>("set_settings", {
      startWithWindows: s.start_with_windows, autoMirror: s.auto_mirror, startHidden: s.start_hidden,
      checkUpdates: s.check_updates, autoAttach: s.auto_attach,
    }),
  setTheme: (theme: string) => call<void>("set_theme", { theme }),
  syncOutputs: (mic: string | null) => call<{ device: string; latency_ms: number; delay_ms: number }[]>("sync_outputs", { mic }),
  listMicrophones: () => call<string[]>("list_microphones"),
  setLatency: (ms: number) => call<Settings>("set_latency", { ms }),
  setShortcut: (what: string, combo: string) => call<Settings>("set_shortcut", { what, combo }),
  setOnboarded: (done: boolean) => call<Settings>("set_onboarded", { done }),

  setEq: (eq: Eq) => call<void>("set_eq", { eq }),
  eqResponse: (points: number, device: string | null) => call<[number, number][]>("eq_response", { points, device }),
  saveEqPreset: (name: string) => call<string[]>("save_eq_preset", { name }),
  deleteEqPreset: (name: string) => call<string[]>("delete_eq_preset", { name }),
  applyEqPreset: (name: string) => call<Eq>("apply_eq_preset", { name }),
  setTargetEq: (name: string, eq: Eq | null) => call<void>("set_target_eq", { name, eq }),

  appStats: () => call<Stats>("app_stats"),
  activityLog: () => call<LogEvent[]>("activity_log"),
  openAudioLog: () => call<void>("open_audio_log"),

  checkUpdate: () => call<UpdateCheck>("check_update"),
  lastUpdateCheck: () => call<UpdateCheck | null>("last_update_check"),
  installUpdate: () => call<void>("install_update"),
  applyUpdate: () => call<void>("apply_update"),
  updateProgress: () => call<UpdateProgress | null>("update_progress"),
  openRelease: () => call<void>("open_release"),
  openLink: (what: string) => call<void>("open_link", { what }),
  updatedFrom: () => call<string | null>("updated_from"),

  profileApply: (name: string) => call<Settings>("profile_apply", { name }),
  profileSave: (name: string, icon?: string, apps?: string[]) => call<Settings>("profile_save", { name, icon: icon ?? null, apps: apps ?? null }),
  profileDelete: (name: string) => call<Settings>("profile_delete", { name }),
  profileSetApps: (name: string, apps: string[], icon?: string) => call<Settings>("profile_set_apps", { name, apps, icon: icon ?? null }),
  profilesAuto: (on: boolean) => call<Settings>("profiles_auto", { on }),
  addonsList: () => call<AddonView[]>("addons_list"),
  addonsRefresh: () => call<AddonView[]>("addons_refresh"),
  addonsInstall: (id: string) => call<AddonView[]>("addons_install", { id }),
  addonsCancel: (id: string) => call<void>("addons_cancel", { id }),
  addonsRemove: (id: string) => call<AddonView[]>("addons_remove", { id }),
  addonsAutoUpdate: (on?: boolean) => call<boolean>("addons_auto_update", { on: on ?? null }),
  addonsSetEnabled: (id: string, on: boolean) => call<AddonView[]>("addons_set_enabled", { id, on }),
  addonCall: <T = unknown>(id: string, method: string, params?: unknown) => call<T>("addon_call", { id, method, params: params ?? null }),

  virtualInput: () => call<VirtualInput>("virtual_input"),
  installCable: () => call<string>("install_cable"),
  uninstallCable: () => call<void>("uninstall_cable"),
  openCableDownload: () => call<void>("open_cable_download"),
  setDefaultOutput: (name: string) => call<string>("set_default_output", { name }),
  openOutputSettings: () => call<void>("open_output_settings"),
  quickSetup: (targets: string[], latencyMs: number) => call<QuickSetupResult>("quick_setup", { targets, latencyMs }),
  undoQuickSetup: () => call<string>("undo_quick_setup"),
  roomsState: () => call<RoomsState>("rooms_state"),
  openMainWindow: (view: string | null) => call<void>("open_main_window", { view }),
  setMiniPosition: (x: number, y: number) => call<void>("set_mini_position", { x, y }),
  stopHosting: () => call<void>("stop_hosting"),
  leaveRoom: () => call<void>("leave_room"),
  setRoomVolume: (gain: number | null, muted: boolean | null) => call<void>("set_room_volume", { gain, muted }),

  winMinimize: () => call<void>("win_minimize"),
  winToggleMaximize: () => call<void>("win_toggle_maximize"),
  winHide: () => call<void>("win_hide"),
  quit: () => call<void>("quit"),
  uninstallSteps: (keepSettings: boolean) => call<unknown>("uninstall", { startup: true, shortcuts: true, config: !keepSettings }),
  runUninstaller: () => call<void>("run_windows_uninstaller"),
};

export function on<T>(event: string, fn: (payload: T) => void): () => void {
  let un: UnlistenFn | null = null;
  let dead = false;
  listen<T>(event, (e) => fn(e.payload)).then((u) => (dead ? u() : (un = u)));
  return () => { dead = true; un?.(); };
}

export const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
