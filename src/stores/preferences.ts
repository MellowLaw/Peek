import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type { MonitorInfo, PanelId, Preferences, ShortcutId, ShortcutStates } from "../types/peek";

export const DEFAULT_SHORTCUTS: Record<ShortcutId, string> = {
  toggle: "Ctrl+Alt+Space",
  captureRegion: "Ctrl+Alt+S",
  captureFull: "Ctrl+Alt+P",
  captureOcr: "Ctrl+Alt+O",
  captureColor: "Ctrl+Alt+I",
  captureRecord: "Ctrl+Alt+R",
  openMusic: "Ctrl+Alt+M",
  openAi: "Ctrl+Alt+A",
  openFiles: "Ctrl+Alt+F",
  openClipboard: "Ctrl+Alt+V",
  openNotes: "Ctrl+Alt+N",
  openTimer: "Ctrl+Alt+T",
  openControls: "Ctrl+Alt+C",
  openCamera: "Ctrl+Alt+K",
  toggleMicMute: "Ctrl+Alt+U",
  toggleMasterMute: "Ctrl+Alt+0",
  toggleDnd: "Ctrl+Alt+D",
  openFloatingNote: "Ctrl+Alt+J",
  openFloatingCamera: "Ctrl+Alt+W",
  mediaPlayPause: "",
  mediaNext: "",
  mediaPrev: "",
  snapLeft: "",
  snapRight: "",
  snapMaximize: "",
  snapCenter: "",
};

export const DEFAULT_PANELS: PanelId[] = [
  "music",
  "ai",
  "files",
  "capture",
  "camera",
  "controls",
  "clipboard",
  "timer",
  "notes",
  "notifications",
  "settings",
];

export const DEFAULT_PREFERENCES: Preferences = {
  hoverPreview: true,
  hoverDelayMs: 80,
  alwaysVisible: true,
  hideInFullscreen: true,
  autoCloseMode: "leaveAndClick",
  reducedMotion: false,
  accent: "neutral",
  sizePreset: "standard",
  monitorName: "",
  enabledPanels: DEFAULT_PANELS,
  toggleShortcut: "Ctrl+Alt+Space",
  captureShortcut: "Ctrl+Alt+S",
  shortcuts: DEFAULT_SHORTCUTS,
  lyricsEnabled: true,
  idleLyricsEnabled: true,
  autostart: false,
  clipboardHistoryEnabled: false,
  notificationsEnabled: false,
  doNotDisturb: false,
  hideSensitiveNotifications: false,
  notificationHistoryEnabled: true,
  mutedSources: [],
  localApiEnabled: false,
  localApiPort: 48123,
  localApiToken: "",
  pinnedRepos: [],
  pinnedAiProviders: [],
  pinnedIdleWidgets: [],
  aiLiveQuotaEnabled: false,
  aiBudgets: {
    claude5hTokens: 25_000_000,
    claudeWeeklyTokens: 150_000_000,
    gemini5hTokens: 100_000_000,
    geminiWeeklyTokens: 500_000_000,
    codex5hTokens: 25_000_000,
    codexWeeklyTokens: 150_000_000,
  },
  cameraPanelAdded: true,
  skippedUpdateVersion: "",
};

const DEFAULT_SHORTCUT_STATES: ShortcutStates = {
  toggle: false,
  capture: false,
  toggleError: "",
  captureError: "",
  entries: {},
};

type PreferencesState = {
  preferences: Preferences;
  ready: boolean;
  saving: boolean;
  error: string;
  monitors: MonitorInfo[];
  shortcuts: ShortcutStates;
  load: () => Promise<void>;
  save: (change: Partial<Preferences>) => Promise<boolean>;
  refreshMonitors: () => Promise<void>;
  refreshShortcuts: () => Promise<void>;
};

export const usePreferences = create<PreferencesState>((set, get) => ({
  preferences: DEFAULT_PREFERENCES,
  ready: false,
  saving: false,
  error: "",
  monitors: [],
  shortcuts: DEFAULT_SHORTCUT_STATES,
  load: async () => {
    try {
      const [preferences, monitors, shortcuts] = await Promise.all([
        invoke<Preferences>("get_preferences"),
        invoke<MonitorInfo[]>("list_monitors").catch(() => [] as MonitorInfo[]),
        invoke<ShortcutStates>("shortcut_states").catch(() => DEFAULT_SHORTCUT_STATES),
      ]);
      set({ preferences, monitors, shortcuts, ready: true, error: "" });
    } catch (error) {
      set({ error: String(error) });
    }
  },
  save: async (change) => {
    if (!get().ready || get().saving) return false;
    const next = { ...get().preferences, ...change };
    set({ saving: true, error: "" });
    try {
      const saved = await invoke<Preferences>("save_preferences", { preferences: next });
      const shortcuts = await invoke<ShortcutStates>("shortcut_states").catch(() => get().shortcuts);
      set({ preferences: saved, shortcuts, saving: false });
      return true;
    } catch (error) {
      set({ error: String(error), saving: false });
      return false;
    }
  },
  refreshMonitors: async () => {
    try {
      const monitors = await invoke<MonitorInfo[]>("list_monitors");
      set({ monitors });
    } catch {
      // Ignore transient display enumeration failures
    }
  },
  refreshShortcuts: async () => {
    try {
      const shortcuts = await invoke<ShortcutStates>("shortcut_states");
      set({ shortcuts });
    } catch {
      // Keep prior status
    }
  },
}));
