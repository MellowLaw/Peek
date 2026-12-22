use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use tauri::Manager;

pub const ALL_PANELS: [&str; 11] = [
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

pub const AI_PROVIDERS: [&str; 3] = ["claude", "gemini", "codex"];

pub const IDLE_WIDGET_IDS: [&str; 10] = [
    "date", "cpu", "gpu", "ram", "battery", "volume", "mic", "alerts", "dnd", "files",
];

pub const DEFAULT_SHORTCUTS: &[(&str, &str)] = &[
    ("toggle", "Ctrl+Alt+Space"),
    ("captureRegion", "Ctrl+Alt+S"),
    ("captureFull", "Ctrl+Alt+P"),
    ("captureOcr", "Ctrl+Alt+O"),
    ("captureColor", "Ctrl+Alt+I"),
    ("captureRecord", "Ctrl+Alt+R"),
    ("openMusic", "Ctrl+Alt+M"),
    ("openAi", "Ctrl+Alt+A"),
    ("openFiles", "Ctrl+Alt+F"),
    ("openClipboard", "Ctrl+Alt+V"),
    ("openNotes", "Ctrl+Alt+N"),
    ("openTimer", "Ctrl+Alt+T"),
    ("openControls", "Ctrl+Alt+C"),
    ("openCamera", "Ctrl+Alt+K"),
    ("toggleMicMute", "Ctrl+Alt+U"),
    ("toggleMasterMute", "Ctrl+Alt+0"),
    ("toggleDnd", "Ctrl+Alt+D"),
    ("openFloatingNote", "Ctrl+Alt+J"),
    ("openFloatingCamera", "Ctrl+Alt+W"),
    ("mediaPlayPause", ""),
    ("mediaNext", ""),
    ("mediaPrev", ""),
    ("snapLeft", ""),
    ("snapRight", ""),
    ("snapMaximize", ""),
    ("snapCenter", ""),
];

pub fn default_shortcuts_map() -> BTreeMap<String, String> {
    DEFAULT_SHORTCUTS
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

/// Validate and canonicalize a global shortcut string (e.g. `Ctrl+Alt+S` or `F2`).
/// Empty string means unassigned. Dedicated function/special/numpad/media keys may be bound
/// standalone; regular typing keys require at least one modifier so normal typing isn't hijacked.
pub fn validate_shortcut_combo(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut has_super = false;
    let mut key: Option<String> = None;

    for part in trimmed.split('+') {
        let tok = part.trim();
        if tok.is_empty() {
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => has_ctrl = true,
            "alt" | "option" => has_alt = true,
            "shift" => has_shift = true,
            "super" | "meta" | "win" | "cmd" | "command" => has_super = true,
            other => {
                if key.is_some() {
                    return Err("Shortcut can only contain one main key".into());
                }
                let canonical = canonical_shortcut_key(other)
                    .ok_or_else(|| format!("Unsupported shortcut key: {tok}"))?;
                key = Some(canonical);
            }
        }
    }

    let main_key = key.ok_or_else(|| "Shortcut needs a key alongside modifiers".to_string())?;
    let has_mod = has_ctrl || has_alt || has_shift || has_super;
    if !has_mod && !is_standalone_shortcut_key(&main_key) {
        return Err(
            "Add Ctrl, Alt, Shift, or Win for typing keys, or use a function/special key like F2"
                .into(),
        );
    }

    let mut out = Vec::new();
    if has_ctrl {
        out.push("Ctrl".to_string());
    }
    if has_alt {
        out.push("Alt".to_string());
    }
    if has_shift {
        out.push("Shift".to_string());
    }
    if has_super {
        out.push("Super".to_string());
    }
    out.push(main_key);
    Ok(out.join("+"))
}

fn is_standalone_shortcut_key(canonical: &str) -> bool {
    if let Some(rest) = canonical.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u8>() {
            if (1..=24).contains(&n) {
                return true;
            }
        }
    }
    matches!(
        canonical,
        "PrintScreen"
            | "Pause"
            | "ScrollLock"
            | "Insert"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Numpad0"
            | "Numpad1"
            | "Numpad2"
            | "Numpad3"
            | "Numpad4"
            | "Numpad5"
            | "Numpad6"
            | "Numpad7"
            | "Numpad8"
            | "Numpad9"
            | "NumpadAdd"
            | "NumpadSubtract"
            | "NumpadMultiply"
            | "NumpadDivide"
            | "NumpadDecimal"
            | "MediaPlayPause"
            | "MediaTrackNext"
            | "MediaTrackPrevious"
            | "MediaStop"
            | "AudioVolumeMute"
            | "AudioVolumeUp"
            | "AudioVolumeDown"
    )
}

fn canonical_shortcut_key(lower: &str) -> Option<String> {
    if lower.len() == 1 {
        let ch = lower.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase().to_string());
        }
        if ch.is_ascii_digit() {
            return Some(ch.to_string());
        }
        return match ch {
            '-' => Some("Minus".into()),
            '=' => Some("Equal".into()),
            '[' => Some("BracketLeft".into()),
            ']' => Some("BracketRight".into()),
            '\\' => Some("Backslash".into()),
            ';' => Some("Semicolon".into()),
            '\'' => Some("Quote".into()),
            ',' => Some("Comma".into()),
            '.' => Some("Period".into()),
            '/' => Some("Slash".into()),
            '`' => Some("Backquote".into()),
            _ => None,
        };
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u8>() {
            if (1..=24).contains(&n) {
                return Some(format!("F{n}"));
            }
        }
    }
    let named = match lower {
        "space" => "Space",
        "tab" => "Tab",
        "enter" | "return" => "Enter",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "PageUp",
        "pagedown" | "pgdn" => "PageDown",
        "printscreen" | "prtsc" | "prtscr" => "PrintScreen",
        "pause" => "Pause",
        "scrolllock" => "ScrollLock",
        "numpad0" | "num0" => "Numpad0",
        "numpad1" | "num1" => "Numpad1",
        "numpad2" | "num2" => "Numpad2",
        "numpad3" | "num3" => "Numpad3",
        "numpad4" | "num4" => "Numpad4",
        "numpad5" | "num5" => "Numpad5",
        "numpad6" | "num6" => "Numpad6",
        "numpad7" | "num7" => "Numpad7",
        "numpad8" | "num8" => "Numpad8",
        "numpad9" | "num9" => "Numpad9",
        "numpadadd" => "NumpadAdd",
        "numpadsubtract" => "NumpadSubtract",
        "numpadmultiply" => "NumpadMultiply",
        "numpaddivide" => "NumpadDivide",
        "numpaddecimal" => "NumpadDecimal",
        "mediaplaypause" => "MediaPlayPause",
        "mediatracknext" => "MediaTrackNext",
        "mediatrackprevious" => "MediaTrackPrevious",
        "mediastop" => "MediaStop",
        "audiovolumemute" => "AudioVolumeMute",
        "audiovolumeup" => "AudioVolumeUp",
        "audiovolumedown" => "AudioVolumeDown",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "minus" => "Minus",
        "equal" => "Equal",
        "bracketleft" => "BracketLeft",
        "bracketright" => "BracketRight",
        "backslash" => "Backslash",
        "semicolon" => "Semicolon",
        "quote" => "Quote",
        "comma" => "Comma",
        "period" => "Period",
        "slash" => "Slash",
        "backquote" => "Backquote",
        _ => return None,
    };
    Some(named.to_string())
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Accent {
    #[default]
    Neutral,
    Blue,
    Green,
    Amber,
    Rose,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SizePreset {
    Compact,
    #[default]
    Standard,
    Large,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoCloseMode {
    Off,
    ClickOutside,
    #[default]
    LeaveAndClick,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderBudgets {
    pub claude_5h_tokens: u64,
    pub claude_weekly_tokens: u64,
    pub gemini_5h_tokens: u64,
    pub gemini_weekly_tokens: u64,
    pub codex_5h_tokens: u64,
    pub codex_weekly_tokens: u64,
}

impl Default for ProviderBudgets {
    fn default() -> Self {
        Self {
            claude_5h_tokens: 25_000_000,
            claude_weekly_tokens: 150_000_000,
            gemini_5h_tokens: 100_000_000,
            gemini_weekly_tokens: 500_000_000,
            codex_5h_tokens: 25_000_000,
            codex_weekly_tokens: 150_000_000,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub hover_preview: bool,
    pub hover_delay_ms: u32,
    pub always_visible: bool,
    #[serde(default = "default_true")]
    pub hide_in_fullscreen: bool,
    pub auto_close_mode: AutoCloseMode,
    pub reduced_motion: bool,
    pub accent: Accent,
    pub size_preset: SizePreset,
    pub monitor_name: String,
    pub enabled_panels: Vec<String>,
    pub toggle_shortcut: String,
    pub capture_shortcut: String,
    #[serde(default)]
    pub shortcuts: BTreeMap<String, String>,
    pub lyrics_enabled: bool,
    #[serde(default = "default_true")]
    pub idle_lyrics_enabled: bool,
    pub autostart: bool,
    pub clipboard_history_enabled: bool,
    pub notifications_enabled: bool,
    pub do_not_disturb: bool,
    pub hide_sensitive_notifications: bool,
    pub notification_history_enabled: bool,
    pub muted_sources: Vec<String>,
    pub local_api_enabled: bool,
    pub local_api_port: u16,
    pub local_api_token: String,
    pub pinned_repos: Vec<String>,
    pub pinned_ai_providers: Vec<String>,
    #[serde(default)]
    pub pinned_idle_widgets: Vec<String>,
    #[serde(default)]
    pub ai_live_quota_enabled: bool,
    pub ai_budgets: ProviderBudgets,
    #[serde(default)]
    pub camera_panel_added: bool,
    #[serde(default)]
    pub skipped_update_version: String,
}

fn default_true() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            hover_preview: true,
            hover_delay_ms: 80,
            always_visible: true,
            hide_in_fullscreen: true,
            auto_close_mode: AutoCloseMode::LeaveAndClick,
            reduced_motion: false,
            accent: Accent::Neutral,
            size_preset: SizePreset::Standard,
            monitor_name: String::new(),
            enabled_panels: ALL_PANELS.iter().map(|s| (*s).to_string()).collect(),
            toggle_shortcut: "Ctrl+Alt+Space".into(),
            capture_shortcut: "Ctrl+Alt+S".into(),
            shortcuts: default_shortcuts_map(),
            lyrics_enabled: true,
            idle_lyrics_enabled: true,
            autostart: false,
            clipboard_history_enabled: false,
            notifications_enabled: false,
            do_not_disturb: false,
            hide_sensitive_notifications: false,
            notification_history_enabled: true,
            muted_sources: Vec::new(),
            local_api_enabled: false,
            local_api_port: 48123,
            local_api_token: String::new(),
            pinned_repos: Vec::new(),
            pinned_ai_providers: Vec::new(),
            pinned_idle_widgets: Vec::new(),
            ai_live_quota_enabled: false,
            ai_budgets: ProviderBudgets::default(),
            camera_panel_added: true,
            skipped_update_version: String::new(),
        }
    }
}

impl Preferences {
    pub fn normalize(mut self) -> Self {
        self.hover_delay_ms = self.hover_delay_ms.clamp(0, 1200);
        if self.local_api_port < 1024 {
            self.local_api_port = 48123;
        }
        let clamp_budget = |v: u64| v.clamp(100_000, 10_000_000_000);
        self.ai_budgets.claude_5h_tokens = clamp_budget(self.ai_budgets.claude_5h_tokens);
        self.ai_budgets.claude_weekly_tokens = clamp_budget(self.ai_budgets.claude_weekly_tokens);
        self.ai_budgets.gemini_5h_tokens = clamp_budget(self.ai_budgets.gemini_5h_tokens);
        self.ai_budgets.gemini_weekly_tokens = clamp_budget(self.ai_budgets.gemini_weekly_tokens);
        self.ai_budgets.codex_5h_tokens = clamp_budget(self.ai_budgets.codex_5h_tokens);
        self.ai_budgets.codex_weekly_tokens = clamp_budget(self.ai_budgets.codex_weekly_tokens);
        let mut panels = Vec::new();
        for candidate in self.enabled_panels {
            if candidate == "tools" {
                for tool in ["clipboard", "timer", "notes"] {
                    let t = tool.to_string();
                    if !panels.contains(&t) {
                        panels.push(t);
                    }
                }
            } else if ALL_PANELS.contains(&candidate.as_str()) && !panels.contains(&candidate) {
                panels.push(candidate);
            }
        }
        if panels.is_empty() {
            panels = ALL_PANELS.iter().map(|s| (*s).to_string()).collect();
        } else if !panels.iter().any(|p| p == "settings") {
            panels.push("settings".to_string());
        }
        if !self.camera_panel_added {
            if !panels.iter().any(|p| p == "camera") {
                if let Some(cap_idx) = panels.iter().position(|p| p == "capture") {
                    panels.insert(cap_idx + 1, "camera".to_string());
                } else if let Some(set_idx) = panels.iter().position(|p| p == "settings") {
                    panels.insert(set_idx, "camera".to_string());
                } else {
                    panels.push("camera".to_string());
                }
            }
            self.camera_panel_added = true;
        }
        self.enabled_panels = panels;
        let mut pinned_ai = Vec::new();
        for provider in self.pinned_ai_providers {
            if AI_PROVIDERS.contains(&provider.as_str()) && !pinned_ai.contains(&provider) {
                pinned_ai.push(provider);
            }
        }
        self.pinned_ai_providers = pinned_ai;
        let mut pinned_idle = Vec::new();
        for widget in self.pinned_idle_widgets {
            if IDLE_WIDGET_IDS.contains(&widget.as_str())
                && !pinned_idle.contains(&widget)
                && pinned_idle.len() < 6
            {
                pinned_idle.push(widget);
            }
        }
        self.pinned_idle_widgets = pinned_idle;

        let was_empty_map = self.shortcuts.is_empty();
        let mut normalized_shortcuts = default_shortcuts_map();
        if was_empty_map {
            let legacy_toggle = self.toggle_shortcut.trim();
            if !legacy_toggle.is_empty() {
                if let Ok(canon) = validate_shortcut_combo(legacy_toggle) {
                    normalized_shortcuts.insert("toggle".into(), canon);
                }
            }
            let legacy_cap = self.capture_shortcut.trim();
            if !legacy_cap.is_empty() {
                if let Ok(canon) = validate_shortcut_combo(legacy_cap) {
                    normalized_shortcuts.insert("captureRegion".into(), canon);
                }
            }
        } else {
            for (k, default_val) in DEFAULT_SHORTCUTS {
                if let Some(raw) = self.shortcuts.get(*k) {
                    let val =
                        validate_shortcut_combo(raw).unwrap_or_else(|_| (*default_val).into());
                    normalized_shortcuts.insert((*k).to_string(), val);
                }
            }
        }
        self.toggle_shortcut = normalized_shortcuts
            .get("toggle")
            .cloned()
            .unwrap_or_else(|| "Ctrl+Alt+Space".into());
        self.capture_shortcut = normalized_shortcuts
            .get("captureRegion")
            .cloned()
            .unwrap_or_default();
        self.shortcuts = normalized_shortcuts;
        if self.local_api_enabled && self.local_api_token.trim().is_empty() {
            #[cfg(windows)]
            {
                self.local_api_token = crate::windows::generate_random_hex(16);
            }
            #[cfg(not(windows))]
            {
                self.local_api_token = "peek-local-token".into();
            }
        }
        self
    }

    pub fn privacy_policy(&self) -> crate::activity::PrivacyPolicy {
        crate::activity::PrivacyPolicy {
            do_not_disturb: self.do_not_disturb,
            hide_sensitive: self.hide_sensitive_notifications,
            keep_history: self.notification_history_enabled,
            muted_sources: self.muted_sources.clone(),
        }
    }
}

pub struct PreferencesState(pub Mutex<Preferences>);

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutEntryState {
    pub active: bool,
    pub error: String,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutStates {
    pub toggle: bool,
    pub capture: bool,
    pub toggle_error: String,
    pub capture_error: String,
    pub entries: BTreeMap<String, ShortcutEntryState>,
}

pub struct ShortcutsState(pub Mutex<ShortcutStates>);

/// Shared atomic JSON writer used by preferences, activity history, file shelf, and notes.
pub fn write_json_atomic<T: Serialize + ?Sized>(
    directory: &Path,
    file_name: &str,
    value: &T,
) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    temporary
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temporary
        .persist(directory.join(file_name))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn load_from_disk(app: &tauri::AppHandle) -> Result<Preferences, String> {
    let path = app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?
        .join("preferences.json");
    match std::fs::read(path) {
        Ok(bytes) => {
            let parsed: Preferences =
                serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
            Ok(parsed.normalize())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub fn get_preferences(
    app: tauri::AppHandle,
    state: tauri::State<'_, PreferencesState>,
) -> Result<Preferences, String> {
    let loaded = load_from_disk(&app)?;
    *state.0.lock().unwrap() = loaded.clone();
    Ok(loaded)
}

#[tauri::command]
pub fn shortcut_states(state: tauri::State<'_, ShortcutsState>) -> ShortcutStates {
    state.0.lock().unwrap().clone()
}

#[cfg(windows)]
#[tauri::command]
pub fn get_autostart_status(
    state: tauri::State<'_, PreferencesState>,
) -> crate::windows::AutostartStatus {
    let enabled = state.0.lock().unwrap().autostart;
    crate::windows::inspect_autostart(enabled)
}

#[cfg(not(windows))]
#[tauri::command]
pub fn get_autostart_status(state: tauri::State<'_, PreferencesState>) -> serde_json::Value {
    let enabled = state.0.lock().unwrap().autostart;
    serde_json::json!({
        "enabledInPrefs": enabled,
        "registered": false,
        "pathMatches": false,
        "targetExists": false,
        "disabledByWindows": false,
        "registeredPath": ""
    })
}

#[tauri::command]
pub async fn save_preferences(
    app: tauri::AppHandle,
    preferences: Preferences,
) -> Result<Preferences, String> {
    let next = preferences.normalize();
    let previous = app.state::<PreferencesState>().0.lock().unwrap().clone();

    let directory = app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?;
    write_json_atomic(&directory, "preferences.json", &next)?;

    if next.autostart != previous.autostart {
        #[cfg(windows)]
        crate::windows::set_autostart(next.autostart)?;
    }

    *app.state::<PreferencesState>().0.lock().unwrap() = next.clone();

    if next.shortcuts != previous.shortcuts
        || next.toggle_shortcut != previous.toggle_shortcut
        || next.capture_shortcut != previous.capture_shortcut
    {
        let states = crate::register_shortcuts(&app, &next);
        *app.state::<ShortcutsState>().0.lock().unwrap() = states;
    }

    if next.ai_live_quota_enabled != previous.ai_live_quota_enabled {
        app.state::<crate::dev_monitor::DevMonitorState>()
            .set_live_quota_enabled(next.ai_live_quota_enabled);
    }

    app.state::<crate::activity::ActivityManager>()
        .update_policy(next.privacy_policy());

    if next.notifications_enabled != previous.notifications_enabled {
        crate::notifications::set_enabled(&app, next.notifications_enabled);
    }

    if next.clipboard_history_enabled != previous.clipboard_history_enabled {
        app.state::<std::sync::Arc<crate::tools::ToolsState>>()
            .set_clipboard_enabled(next.clipboard_history_enabled);
    }

    if next.always_visible != previous.always_visible
        || next.hide_in_fullscreen != previous.hide_in_fullscreen
    {
        crate::island::sync_visibility(&app, next.always_visible, next.hide_in_fullscreen);
    }

    if next.local_api_enabled != previous.local_api_enabled
        || next.local_api_port != previous.local_api_port
        || next.local_api_token != previous.local_api_token
    {
        crate::local_api::sync_config(
            app.clone(),
            next.local_api_enabled,
            next.local_api_port,
            next.local_api_token.clone(),
        )
        .await;
    }

    if next.monitor_name != previous.monitor_name
        || next.size_preset != previous.size_preset
        || next.always_visible != previous.always_visible
        || next.hide_in_fullscreen != previous.hide_in_fullscreen
    {
        let _ = crate::island::reanchor(&app).await;
    }

    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_preferences_default_new_fields() {
        let preferences: Preferences = serde_json::from_str(
            r#"{"hoverPreview":false,"dictationShortcut":"Ctrl+Alt+V","enabledPanels":["music","voice","settings"]}"#,
        )
        .unwrap();
        let normalized = preferences.normalize();
        assert!(!normalized.hover_preview);
        assert!(normalized.always_visible);
        assert!(normalized.hide_in_fullscreen);
        assert_eq!(
            serde_json::to_value(normalized.auto_close_mode).unwrap(),
            "leaveAndClick"
        );
        assert!(!normalized.reduced_motion);
        assert!(matches!(normalized.accent, Accent::Neutral));
        assert_eq!(normalized.hover_delay_ms, 80);
        assert_eq!(normalized.toggle_shortcut, "Ctrl+Alt+Space");
        assert!(normalized.idle_lyrics_enabled);
        assert_eq!(
            normalized.enabled_panels,
            vec!["music", "camera", "settings"]
        );
        assert!(normalized.camera_panel_added);

        let legacy_tools: Preferences =
            serde_json::from_str(r#"{"enabledPanels":["music","capture","tools","settings"]}"#)
                .unwrap();
        assert_eq!(
            legacy_tools.normalize().enabled_panels,
            vec![
                "music",
                "capture",
                "camera",
                "clipboard",
                "timer",
                "notes",
                "settings"
            ]
        );
        let budgets_json = serde_json::to_value(&normalized.ai_budgets).unwrap();
        assert_eq!(budgets_json["claude5hTokens"], 25_000_000);
        assert_eq!(budgets_json["geminiWeeklyTokens"], 500_000_000);
        assert!(normalized.pinned_ai_providers.is_empty());
        assert!(normalized.pinned_idle_widgets.is_empty());
        assert!(!normalized.ai_live_quota_enabled);
        assert_eq!(
            normalized.shortcuts.get("toggle").map(String::as_str),
            Some("Ctrl+Alt+Space")
        );
        assert_eq!(
            normalized
                .shortcuts
                .get("captureRegion")
                .map(String::as_str),
            Some("Ctrl+Alt+S")
        );
    }

    #[test]
    fn validates_and_canonicalizes_shortcut_combos() {
        use std::str::FromStr;
        assert_eq!(validate_shortcut_combo("").unwrap(), "");
        assert_eq!(
            validate_shortcut_combo("alt + ctrl + k").unwrap(),
            "Ctrl+Alt+K"
        );
        assert_eq!(
            validate_shortcut_combo("shift+ctrl+space").unwrap(),
            "Ctrl+Shift+Space"
        );
        for (raw, expected) in [
            ("f2", "F2"),
            ("F13", "F13"),
            ("printscreen", "PrintScreen"),
            ("pause", "Pause"),
            ("scrolllock", "ScrollLock"),
            ("insert", "Insert"),
            ("numpad5", "Numpad5"),
            ("mediaplaypause", "MediaPlayPause"),
            ("Ctrl+F2", "Ctrl+F2"),
        ] {
            let canonical = validate_shortcut_combo(raw).unwrap();
            assert_eq!(canonical, expected);
            assert!(
                tauri_plugin_global_shortcut::Shortcut::from_str(&canonical).is_ok(),
                "global-shortcut failed to parse canonical key {canonical}"
            );
        }
        assert!(validate_shortcut_combo("K").is_err());
        assert!(validate_shortcut_combo("Space").is_err());
        assert!(validate_shortcut_combo("Ctrl+Alt").is_err());
    }

    #[test]
    fn preferences_round_trip_and_reject_invalid_values() {
        let value = serde_json::json!({"hoverPreview":false,"reducedMotion":true,"accent":"blue","autoCloseMode":"clickOutside"});
        let preferences: Preferences = serde_json::from_value(value).unwrap();
        assert!(!preferences.hover_preview);
        assert!(preferences.reduced_motion);
        assert!(matches!(preferences.accent, Accent::Blue));
        assert!(matches!(
            preferences.auto_close_mode,
            AutoCloseMode::ClickOutside
        ));
        assert!(serde_json::from_str::<Preferences>(r#"{"accent":"unknown"}"#).is_err());
        assert!(serde_json::from_str::<Preferences>(r#"{"hoverPreview":"yes"}"#).is_err());
        assert!(serde_json::from_str::<Preferences>(r#"{"autoCloseMode":"bad"}"#).is_err());
    }

    #[test]
    fn normalize_clamps_values_and_keeps_settings_panel() {
        let prefs = Preferences {
            hover_delay_ms: 5000,
            local_api_port: 80,
            enabled_panels: vec!["music".into(), "unknown".into(), "music".into()],
            pinned_ai_providers: vec![
                "claude".into(),
                "invalid".into(),
                "claude".into(),
                "codex".into(),
            ],
            ai_budgets: ProviderBudgets {
                claude_5h_tokens: 1,
                codex_weekly_tokens: 99_999_999_999,
                ..ProviderBudgets::default()
            },
            ..Preferences::default()
        }
        .normalize();
        assert_eq!(prefs.hover_delay_ms, 1200);
        assert_eq!(prefs.local_api_port, 48123);
        assert_eq!(prefs.enabled_panels, vec!["music", "settings"]);
        assert_eq!(prefs.pinned_ai_providers, vec!["claude", "codex"]);
        assert_eq!(prefs.ai_budgets.claude_5h_tokens, 100_000);
        assert_eq!(prefs.ai_budgets.codex_weekly_tokens, 10_000_000_000);
    }
}
