export type Mode =
  | "hidden"
  | "idle"
  | "lyrics"
  | "compactBadge"
  | "preview"
  | "activity"
  | "dragTarget"
  | "expanded";

export type PanelId =
  | "music"
  | "ai"
  | "files"
  | "capture"
  | "camera"
  | "controls"
  | "clipboard"
  | "timer"
  | "notes"
  | "notifications"
  | "settings";

export type Accent = "neutral" | "blue" | "green" | "amber" | "rose";
export type SizePreset = "compact" | "standard" | "large";
export type AutoCloseMode = "off" | "clickOutside" | "leaveAndClick";
export type AiProviderId = "claude" | "gemini" | "codex";
export type IdleWidgetId =
  | "date"
  | "cpu"
  | "gpu"
  | "ram"
  | "battery"
  | "volume"
  | "mic"
  | "alerts"
  | "dnd"
  | "files";

export type ShortcutId =
  | "toggle"
  | "captureRegion"
  | "captureFull"
  | "captureOcr"
  | "captureColor"
  | "captureRecord"
  | "openMusic"
  | "openAi"
  | "openFiles"
  | "openClipboard"
  | "openNotes"
  | "openTimer"
  | "openControls"
  | "openCamera"
  | "toggleMicMute"
  | "toggleMasterMute"
  | "toggleDnd"
  | "openFloatingNote"
  | "openFloatingCamera"
  | "mediaPlayPause"
  | "mediaNext"
  | "mediaPrev"
  | "snapLeft"
  | "snapRight"
  | "snapMaximize"
  | "snapCenter";

export type ProviderBudgets = {
  claude5hTokens: number;
  claudeWeeklyTokens: number;
  gemini5hTokens: number;
  geminiWeeklyTokens: number;
  codex5hTokens: number;
  codexWeeklyTokens: number;
};

export type Preferences = {
  hoverPreview: boolean;
  hoverDelayMs: number;
  alwaysVisible: boolean;
  hideInFullscreen: boolean;
  autoCloseMode: AutoCloseMode;
  reducedMotion: boolean;
  accent: Accent;
  sizePreset: SizePreset;
  monitorName: string;
  enabledPanels: PanelId[];
  toggleShortcut: string;
  captureShortcut: string;
  shortcuts: Record<ShortcutId, string>;
  lyricsEnabled: boolean;
  idleLyricsEnabled: boolean;
  autostart: boolean;
  clipboardHistoryEnabled: boolean;
  notificationsEnabled: boolean;
  doNotDisturb: boolean;
  hideSensitiveNotifications: boolean;
  notificationHistoryEnabled: boolean;
  mutedSources: string[];
  localApiEnabled: boolean;
  localApiPort: number;
  localApiToken: string;
  pinnedRepos: string[];
  pinnedAiProviders: AiProviderId[];
  pinnedIdleWidgets: IdleWidgetId[];
  aiLiveQuotaEnabled: boolean;
  aiBudgets: ProviderBudgets;
  cameraPanelAdded: boolean;
  skippedUpdateVersion: string;
};

export type AutostartStatus = {
  enabledInPrefs: boolean;
  registered: boolean;
  pathMatches: boolean;
  targetExists: boolean;
  disabledByWindows: boolean;
  registeredPath: string;
};

export type MonitorInfo = {
  name: string;
  deviceName: string;
  isPrimary: boolean;
  x: number;
  y: number;
  width: number;
  height: number;
  workX: number;
  workY: number;
  workWidth: number;
  workHeight: number;
  scale: number;
};

export type ShortcutEntryState = {
  active: boolean;
  error: string;
};

export type ShortcutStates = {
  toggle: boolean;
  capture: boolean;
  toggleError: string;
  captureError: string;
  entries?: Record<string, ShortcutEntryState>;
};

export type Priority = "low" | "normal" | "high" | "critical";
export type OngoingKind = "recording" | "timer";

export type OngoingBadge = {
  kind: OngoingKind;
  label: string;
  detail: string;
  paused: boolean;
};

export type ActivityItem = {
  id: string;
  source: string;
  title: string;
  body: string;
  priority: Priority;
  createdAtMs: number;
  expiresAtMs: number;
  actionPanel: PanelId | null;
  sensitive: boolean;
};

export type ActivityHubState = {
  activeBanner: ActivityItem | null;
  ongoing: OngoingBadge[];
  notifications: ActivityItem[];
  unreadCount: number;
};
