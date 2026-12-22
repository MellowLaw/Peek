use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Monitor, PhysicalPosition, PhysicalSize, WebviewWindow};
use tokio::sync::watch;

use crate::preferences::{PreferencesState, SizePreset};

pub const STAGE_LOGICAL_W: f64 = 620.0;
pub const STAGE_LOGICAL_H: f64 = 520.0;
pub const EAR_LOGICAL_PX: f64 = 10.0;

#[derive(Default)]
pub struct Transition(AtomicU64);

pub struct CurrentRegionLogical(pub Mutex<(f64, f64, f64)>);

impl Default for CurrentRegionLogical {
    fn default() -> Self {
        Self(Mutex::new((108.0, 30.0, 16.0)))
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareTransitionResult {
    pub token: u64,
    pub defer_region: bool,
}

pub struct CurrentMode(pub Mutex<Mode>);

impl Default for CurrentMode {
    fn default() -> Self {
        Self(Mutex::new(Mode::Idle))
    }
}

pub struct CurrentLogicalSize(pub Mutex<(f64, f64)>);

impl Default for CurrentLogicalSize {
    fn default() -> Self {
        Self(Mutex::new((108.0, 30.0)))
    }
}

pub struct VisibilityWatcher(pub watch::Sender<(bool, bool)>);

#[derive(Default)]
pub struct FullscreenActive(pub AtomicBool);

#[derive(Default)]
pub struct UserHidden(pub AtomicBool);

pub struct ExpandedWatchdog(pub std::sync::Arc<tokio::sync::Notify>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Hidden,
    Idle,
    Lyrics,
    CompactBadge,
    Preview,
    Activity,
    DragTarget,
    Expanded,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub name: String,
    pub device_name: String,
    pub is_primary: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: u32,
    pub work_height: u32,
    pub scale: f64,
}

#[derive(Clone, Copy)]
struct MonitorMetrics {
    left: i32,
    work_width: i32,
    work_height: i32,
    top: i32,
    scale: f64,
}

pub fn logical_dimensions(mode: Mode, preset: SizePreset) -> (f64, f64) {
    match mode {
        Mode::Hidden => (220.0, 4.0),
        Mode::Idle => (108.0, 30.0),
        Mode::Lyrics => (260.0, 38.0),
        Mode::CompactBadge => (236.0, 34.0),
        Mode::Preview => (464.0, 42.0),
        Mode::Activity => (336.0, 52.0),
        Mode::DragTarget => (480.0, 360.0),
        Mode::Expanded => match preset {
            SizePreset::Compact => (480.0, 280.0),
            SizePreset::Standard => (504.0, 320.0),
            SizePreset::Large => (556.0, 360.0),
        },
    }
}

pub fn mode_corner_radius(mode: Mode) -> f64 {
    match mode {
        Mode::Hidden => 0.0,
        Mode::Idle => 16.0,
        Mode::CompactBadge => 18.0,
        Mode::Lyrics => 20.0,
        Mode::Preview => 22.0,
        Mode::Activity => 24.0,
        Mode::DragTarget | Mode::Expanded => 36.0,
    }
}

fn resolve_logical_size(
    mode: Mode,
    preset: SizePreset,
    target_w: Option<f64>,
    target_h: Option<f64>,
) -> (f64, f64) {
    let (def_w, def_h) = logical_dimensions(mode, preset);
    let w = target_w
        .unwrap_or(def_w)
        .clamp(16.0, STAGE_LOGICAL_W - 2.0 * EAR_LOGICAL_PX);
    let h = target_h.unwrap_or(def_h).clamp(2.0, STAGE_LOGICAL_H);
    (w, h)
}

fn even_px(val: f64) -> u32 {
    let n = val.round().max(2.0) as u32;
    if n % 2 == 1 {
        n + 1
    } else {
        n
    }
}

fn ear_logical_for(mode: Mode) -> f64 {
    if matches!(mode, Mode::Hidden) {
        0.0
    } else {
        EAR_LOGICAL_PX
    }
}

pub(crate) fn ease_out_quart(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u * u
}

pub(crate) fn animated_ear_logical(h: f64) -> f64 {
    if h >= 12.0 {
        EAR_LOGICAL_PX.min(h * 0.5)
    } else {
        0.0
    }
}

pub(crate) fn transition_duration_ms(from: (f64, f64), to: (f64, f64), growing: bool) -> u64 {
    let delta = (to.0 - from.0).abs().max((to.1 - from.1).abs());
    let t = ((delta - 32.0) / 260.0).clamp(0.0, 1.0);
    let (min_ms, max_ms) = if growing {
        (100.0, 185.0)
    } else {
        (95.0, 145.0)
    };
    (min_ms + (max_ms - min_ms) * t).round() as u64
}

/// Compute the largest `SetWindowRgn` size that is guaranteed to stay inside BOTH the outgoing
/// and incoming `.notch-shell` before React paints the next state.
pub(crate) fn safe_pre_paint_region(
    cur: (f64, f64),
    next: (f64, f64),
    next_is_hidden: bool,
) -> (f64, f64) {
    if next_is_hidden {
        (0.0, 0.0)
    } else {
        (cur.0.min(next.0), cur.1.min(next.1))
    }
}

fn stage_physical_bounds(metrics: MonitorMetrics) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let max_w = ((metrics.work_width.max(2) as u32) & !1).max(2);
    let stage_w = even_px(STAGE_LOGICAL_W * metrics.scale).min(max_w);
    let stage_h = ((STAGE_LOGICAL_H * metrics.scale).round() as u32)
        .clamp(2, metrics.work_height.max(2) as u32);
    let pos = PhysicalPosition::new(
        metrics.left + (metrics.work_width - stage_w as i32) / 2,
        metrics.top,
    );
    (pos, PhysicalSize::new(stage_w, stage_h))
}

fn resolved_stage_and_scale(
    window: &WebviewWindow,
    metrics: MonitorMetrics,
) -> Result<(PhysicalSize<u32>, f64), String> {
    let (pos, stage_size) = stage_physical_bounds(metrics);
    #[cfg(windows)]
    {
        let (cw, ch, scale) =
            crate::windows::ensure_island_stage_aligned(window, pos, stage_size, metrics.scale)?;
        Ok((PhysicalSize::new(cw, ch), scale))
    }
    #[cfg(not(windows))]
    {
        let _ = (window, pos);
        Ok((stage_size, metrics.scale))
    }
}

async fn resolved_stage_and_scale_async(
    window: &WebviewWindow,
    metrics: MonitorMetrics,
) -> Result<(PhysicalSize<u32>, f64), String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = send.send(resolved_stage_and_scale(&target, metrics));
        })
        .map_err(|e| e.to_string())?;
    receive.await.map_err(|e| e.to_string())?
}

fn region_physical_size(
    mode: Mode,
    logical_w: f64,
    logical_h: f64,
    metrics: MonitorMetrics,
    stage_size: PhysicalSize<u32>,
) -> (u32, u32, i32) {
    let ear_log = ear_logical_for(mode);
    let rw = even_px((logical_w + 2.0 * ear_log) * metrics.scale).min(stage_size.width);
    let rh = ((logical_h * metrics.scale).round() as u32).clamp(2, stage_size.height);
    let ear_px = (ear_log * metrics.scale).round() as i32;
    (rw, rh, ear_px)
}

#[cfg(test)]
fn centered_stage_region_rect(stage_w: u32, region_w: u32, region_h: u32) -> (i32, i32, i32) {
    let sw = (stage_w as i32).max(1);
    let rw = (region_w as i32).clamp(1, sw);
    let left = ((sw - rw) / 2).max(0);
    (left, left + rw, region_h as i32)
}

fn select_monitor(window: &WebviewWindow, preferred_name: &str) -> Result<Monitor, String> {
    if !preferred_name.is_empty() {
        if let Ok(monitors) = window.available_monitors() {
            if let Some(found) = monitors
                .into_iter()
                .find(|m| m.name().map(|n| n.as_str()) == Some(preferred_name))
            {
                return Ok(found);
            }
        }
    }
    window
        .primary_monitor()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Primary display unavailable".to_string())
}

fn monitor_metrics(
    window: &WebviewWindow,
    preferred_monitor: &str,
) -> Result<MonitorMetrics, String> {
    let monitor = select_monitor(window, preferred_monitor)?;
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    Ok(MonitorMetrics {
        left: area.position.x,
        work_width: area.size.width as i32,
        work_height: area.size.height as i32,
        top: area.position.y,
        scale,
    })
}

/// Return the physical screen rect `(left, top, right, bottom, scale)` of the active visible notch.
#[cfg(windows)]
pub fn monitor_notch_rect(app: &AppHandle, mode: Mode) -> Option<(i32, i32, i32, i32, f64)> {
    let win = app.get_webview_window("main")?;
    let (pref_mon, preset) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (prefs.monitor_name.clone(), prefs.size_preset)
    };
    let m = monitor_metrics(&win, &pref_mon).ok()?;
    let (def_w, def_h) = logical_dimensions(mode, preset);
    let (w, h) = if matches!(mode, Mode::Expanded) {
        let cur = *app.state::<CurrentLogicalSize>().0.lock().unwrap();
        if cur.0 >= 400.0 {
            (cur.0, cur.1.max(240.0))
        } else {
            (def_w, def_h.max(240.0))
        }
    } else {
        (def_w, def_h)
    };
    let (_, stage_size) = stage_physical_bounds(m);
    let (rw, rh, _) = region_physical_size(mode, w, h, m, stage_size);
    let left = m.left + (m.work_width - rw as i32) / 2;
    Some((left, m.top, left + rw as i32, m.top + rh as i32, m.scale))
}

fn apply_settled_region(
    window: &WebviewWindow,
    mode: Mode,
    logical_w: f64,
    logical_h: f64,
    metrics: MonitorMetrics,
) -> Result<(), String> {
    if matches!(mode, Mode::Hidden) {
        #[cfg(windows)]
        return crate::windows::clear_island_region(window);
        #[cfg(not(windows))]
        return Ok(());
    }
    let (stage_size, effective_scale) = resolved_stage_and_scale(window, metrics)?;
    let mut effective_metrics = metrics;
    effective_metrics.scale = effective_scale;
    let (rw, rh, ear_px) =
        region_physical_size(mode, logical_w, logical_h, effective_metrics, stage_size);
    let rounded_bottom = true;
    let radius_logical = mode_corner_radius(mode);
    #[cfg(windows)]
    crate::windows::set_island_region(
        window,
        stage_size.width,
        rw,
        rh,
        effective_scale,
        radius_logical,
        ear_px,
        rounded_bottom,
    )?;
    #[cfg(not(windows))]
    {
        let _ = (stage_size, rw, rh, ear_px, rounded_bottom, radius_logical);
    }
    Ok(())
}

pub fn initialize(
    window: &WebviewWindow,
    monitor_name: &str,
    preset: SizePreset,
    always_visible: bool,
) -> Result<(), String> {
    let initial = if always_visible {
        Mode::Idle
    } else {
        Mode::Hidden
    };
    let (w, h) = logical_dimensions(initial, preset);
    let app = window.app_handle();
    *app.state::<CurrentMode>().0.lock().unwrap() = initial;
    *app.state::<CurrentLogicalSize>().0.lock().unwrap() = (w, h);
    *app.state::<CurrentRegionLogical>().0.lock().unwrap() = if matches!(initial, Mode::Hidden) {
        (0.0, 0.0, 14.0)
    } else {
        (w, h, mode_corner_radius(initial))
    };

    let metrics = monitor_metrics(window, monitor_name)?;
    let (pos, stage_size) = stage_physical_bounds(metrics);
    #[cfg(windows)]
    {
        crate::windows::anchor_island_stage(window, pos, stage_size)?;
        crate::windows::set_webview_transparent_bg(window);
    }
    #[cfg(not(windows))]
    {
        window.set_size(stage_size).map_err(|e| e.to_string())?;
        window.set_position(pos).map_err(|e| e.to_string())?;
    }
    apply_settled_region(window, initial, w, h, metrics)
}

/// Re-apply `WS_POPUP` borderless styles and the active curved HWND region after Tao's
/// `window.show()` resets `GWL_STYLE`/`GWL_EXSTYLE` and triggers `SWP_FRAMECHANGED`.
pub fn restore_frameless_after_show(window: &WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    let preferred_monitor = app
        .state::<PreferencesState>()
        .0
        .lock()
        .unwrap()
        .monitor_name
        .clone();
    let mode = *app.state::<CurrentMode>().0.lock().unwrap();
    let (w, h) = *app.state::<CurrentLogicalSize>().0.lock().unwrap();
    let metrics = monitor_metrics(window, &preferred_monitor)?;
    #[cfg(windows)]
    let drag_active = crate::drop_catcher::is_external_file_drag_active();
    #[cfg(not(windows))]
    let drag_active = false;
    let focusable = matches!(mode, Mode::Expanded) && !drag_active;

    #[cfg(windows)]
    crate::windows::enforce_frameless_popup(window, focusable)?;
    #[cfg(not(windows))]
    let _ = focusable;

    apply_settled_region(window, mode, w, h, metrics)
}

/// Show Peek's main notch window and immediately restore its frameless `WS_POPUP` style and region.
pub fn show_island_window(window: &WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    #[cfg(windows)]
    {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let _ = restore_frameless_after_show(&target);
        });
    }
    Ok(())
}

#[tauri::command]
pub fn get_fullscreen_state(state: tauri::State<'_, FullscreenActive>) -> bool {
    state.0.load(Ordering::Relaxed)
}

pub fn start_visibility_watcher(
    app: AppHandle,
    always_visible: bool,
    hide_in_fullscreen: bool,
) -> VisibilityWatcher {
    let (tx, mut rx) = watch::channel((always_visible, hide_in_fullscreen));
    tauri::async_runtime::spawn(async move {
        let mut was_in_zone = false;
        let mut dwell_started: Option<Instant> = None;
        let mut last_emit = Instant::now() - Duration::from_secs(5);
        let mut last_fs_check = Instant::now() - Duration::from_secs(5);

        while rx
            .wait_for(|&(always, hide_fs)| !always || hide_fs)
            .await
            .is_ok()
        {
            loop {
                let (always_vis, hide_fs) = *rx.borrow();
                if always_vis && !hide_fs {
                    if app
                        .state::<FullscreenActive>()
                        .0
                        .swap(false, Ordering::SeqCst)
                    {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.emit("fullscreen-changed", false);
                        }
                    }
                    was_in_zone = false;
                    dwell_started = None;
                    break;
                }

                let overlay_active = app
                    .try_state::<crate::capture::CaptureState>()
                    .is_some_and(|c| c.is_overlay_active());

                #[cfg(windows)]
                {
                    if overlay_active {
                        was_in_zone = false;
                        dwell_started = None;
                    } else if !hide_fs {
                        if app
                            .state::<FullscreenActive>()
                            .0
                            .swap(false, Ordering::SeqCst)
                        {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.emit("fullscreen-changed", false);
                            }
                        }
                    } else if last_fs_check.elapsed() >= Duration::from_millis(240) {
                        last_fs_check = Instant::now();
                        if let Some(win) = app.get_webview_window("main") {
                            let pref_mon = app
                                .state::<PreferencesState>()
                                .0
                                .lock()
                                .unwrap()
                                .monitor_name
                                .clone();
                            if let Ok(mon) = select_monitor(&win, &pref_mon) {
                                let peek_hwnds = crate::windows::peek_hwnds(&app);
                                let tracker = app.state::<crate::windows::ForegroundTracker>();
                                tracker.record_if_external(&peek_hwnds);
                                let fallback_ext = tracker.best_external(&peek_hwnds);
                                let pos = mon.position();
                                let size = mon.size();
                                let mon_rect = (
                                    pos.x,
                                    pos.y,
                                    pos.x + size.width as i32,
                                    pos.y + size.height as i32,
                                );
                                let area = mon.work_area();
                                let work_rect = (
                                    area.position.x,
                                    area.position.y,
                                    area.position.x + area.size.width as i32,
                                    area.position.y + area.size.height as i32,
                                );
                                let fs_now = crate::windows::is_fullscreen_app_on_monitor(
                                    mon_rect,
                                    work_rect,
                                    &peek_hwnds,
                                    fallback_ext,
                                );
                                let prev = app
                                    .state::<FullscreenActive>()
                                    .0
                                    .swap(fs_now, Ordering::SeqCst);
                                if fs_now != prev {
                                    let _ = win.emit("fullscreen-changed", fs_now);
                                }
                            }
                        }
                    }
                }

                let fs_active =
                    hide_fs && app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
                let user_hidden = app.state::<UserHidden>().0.load(Ordering::Relaxed);
                let is_hidden = *app.state::<CurrentMode>().0.lock().unwrap() == Mode::Hidden;
                let watch_cursor =
                    !overlay_active && !user_hidden && is_hidden && (!always_vis || fs_active);

                #[cfg(windows)]
                {
                    if watch_cursor
                        && !crate::windows::left_mouse_down()
                        && !crate::windows::right_mouse_down()
                    {
                        if let (Some(win), Some((cx, cy))) = (
                            app.get_webview_window("main"),
                            crate::windows::cursor_position(),
                        ) {
                            let pref_mon = app
                                .state::<PreferencesState>()
                                .0
                                .lock()
                                .unwrap()
                                .monitor_name
                                .clone();
                            if let Ok(mon) = select_monitor(&win, &pref_mon) {
                                let scale = mon.scale_factor();
                                let area = mon.work_area();
                                let center_x = area.position.x + (area.size.width as i32) / 2;
                                let half_zone = (140.0 * scale).round() as i32;
                                let top_threshold = area.position.y + (6.0 * scale).round() as i32;
                                let in_zone = cy <= top_threshold
                                    && cy >= area.position.y - 4
                                    && (cx - center_x).abs() <= half_zone;
                                if in_zone {
                                    if fs_active {
                                        if dwell_started.is_none() {
                                            dwell_started = Some(Instant::now());
                                        }
                                        if !was_in_zone
                                            && dwell_started.is_some_and(|t| {
                                                t.elapsed() >= Duration::from_millis(100)
                                            })
                                            && last_emit.elapsed() > Duration::from_millis(180)
                                        {
                                            last_emit = Instant::now();
                                            was_in_zone = true;
                                            let _ = win.emit("top-edge-hover", ());
                                        }
                                    } else {
                                        dwell_started = None;
                                        if !was_in_zone
                                            && last_emit.elapsed() > Duration::from_millis(140)
                                        {
                                            last_emit = Instant::now();
                                            let _ = win.emit("top-edge-hover", ());
                                        }
                                        was_in_zone = true;
                                    }
                                } else {
                                    was_in_zone = false;
                                    dwell_started = None;
                                }
                            }
                        }
                    } else {
                        was_in_zone = false;
                        dwell_started = None;
                    }
                }

                let sleep_ms = if watch_cursor { 25 } else { 250 };
                tokio::select! {
                    _ = rx.changed() => {
                        last_fs_check = Instant::now() - Duration::from_secs(5);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
                }
            }
        }
    });
    VisibilityWatcher(tx)
}

pub fn sync_visibility(app: &AppHandle, always_visible: bool, hide_in_fullscreen: bool) {
    if let Some(watcher) = app.try_state::<VisibilityWatcher>() {
        watcher.0.send_replace((always_visible, hide_in_fullscreen));
    }
}

pub fn start_expanded_watchdog(app: AppHandle) -> ExpandedWatchdog {
    let notify = std::sync::Arc::new(tokio::sync::Notify::new());
    let rx = notify.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            rx.notified().await;
            let mut outside_ticks: u8 = 0;
            let mut last_emit = Instant::now() - Duration::from_secs(5);
            while *app.state::<CurrentMode>().0.lock().unwrap() == Mode::Expanded {
                #[cfg(windows)]
                {
                    if let (Some(win), Some((cx, cy)), Some((l, t, r, b, scale))) = (
                        app.get_webview_window("main"),
                        crate::windows::cursor_position(),
                        monitor_notch_rect(&app, Mode::Expanded),
                    ) {
                        let pad = (14.0 * scale).round() as i32;
                        let inside = cx >= l - pad && cx <= r + pad && cy >= t - 6 && cy <= b + pad;
                        if !inside
                            && !crate::windows::left_mouse_down()
                            && !crate::windows::is_auto_close_suppressed()
                        {
                            outside_ticks = outside_ticks.saturating_add(1);
                            if outside_ticks >= 2
                                && last_emit.elapsed() > Duration::from_millis(260)
                            {
                                last_emit = Instant::now();
                                outside_ticks = 0;
                                let _ = win.emit("expanded-cursor-outside", ());
                            }
                        } else {
                            outside_ticks = 0;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(70)).await;
            }
        }
    });
    ExpandedWatchdog(notify)
}

#[tauri::command]
pub fn focus_island_window(window: WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::windows::enforce_frameless_popup(&window, true)?;
    }
    #[cfg(not(windows))]
    {
        let _ = window.set_focusable(true);
    }
    window.set_focus().map_err(|e| e.to_string())
}

static REANCHORING: AtomicBool = AtomicBool::new(false);

struct ReanchorGuard;
impl Drop for ReanchorGuard {
    fn drop(&mut self) {
        REANCHORING.store(false, Ordering::SeqCst);
    }
}

pub async fn reanchor(app: &AppHandle) -> Result<(), String> {
    if REANCHORING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(());
    }
    let _guard = ReanchorGuard;
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    let (preferred_monitor, preset, always_visible, hide_in_fullscreen) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (
            prefs.monitor_name.clone(),
            prefs.size_preset,
            prefs.always_visible,
            prefs.hide_in_fullscreen,
        )
    };
    let fs_suppressed =
        hide_in_fullscreen && app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
    let prev_mode = *app.state::<CurrentMode>().0.lock().unwrap();
    let mut mode = prev_mode;
    if (mode == Mode::Idle || mode == Mode::Lyrics) && (!always_visible || fs_suppressed) {
        mode = Mode::Hidden;
    } else if mode == Mode::Hidden && always_visible && !fs_suppressed {
        mode = Mode::Idle;
    }
    let metrics = monitor_metrics(&window, &preferred_monitor)?;
    let (pos, stage_size) = stage_physical_bounds(metrics);

    let prev_size = *app.state::<CurrentLogicalSize>().0.lock().unwrap();
    let (w, h) = if mode == prev_mode
        && ((matches!(mode, Mode::Idle) && prev_size.0 > 108.0)
            || matches!(mode, Mode::Lyrics)
            || (matches!(mode, Mode::Expanded) && prev_size.0 >= 400.0))
    {
        resolve_logical_size(mode, preset, Some(prev_size.0), Some(prev_size.1))
    } else {
        resolve_logical_size(mode, preset, None, None)
    };

    *app.state::<CurrentMode>().0.lock().unwrap() = mode;
    *app.state::<CurrentLogicalSize>().0.lock().unwrap() = (w, h);
    let token = window
        .state::<Transition>()
        .0
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let expanded = matches!(mode, Mode::Expanded);
    let fs_active = app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
    let user_hidden = app.state::<UserHidden>().0.load(Ordering::Relaxed);
    let overlay_active = app
        .try_state::<crate::capture::CaptureState>()
        .is_some_and(|c| c.is_overlay_active());
    #[cfg(windows)]
    let drag_active = crate::drop_catcher::is_external_file_drag_active();
    #[cfg(not(windows))]
    let drag_active = false;
    let focusable = expanded && !drag_active;

    let target = window.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(()));
                return;
            }
            #[cfg(windows)]
            let res = crate::windows::anchor_island_stage(&target, pos, stage_size)
                .and_then(|_| {
                    if !matches!(mode, Mode::Hidden) && !user_hidden && !overlay_active {
                        crate::windows::set_island_window_visible_raw(
                            &target,
                            true,
                            !drag_active && (fs_active || !matches!(mode, Mode::Idle)),
                        )
                        .map(|_| ())
                    } else {
                        Ok(())
                    }
                })
                .and_then(|_| crate::windows::enforce_frameless_popup(&target, focusable))
                .and_then(|_| apply_settled_region(&target, mode, w, h, metrics))
                .and_then(|_| {
                    if matches!(mode, Mode::Hidden) && (fs_active || user_hidden) {
                        let _ =
                            crate::windows::set_island_window_visible_raw(&target, false, false)?;
                    }
                    Ok(())
                });
            #[cfg(not(windows))]
            let res = target
                .set_size(stage_size)
                .and_then(|_| target.set_position(pos))
                .map_err(|e| e.to_string())
                .and_then(|_| apply_settled_region(&target, mode, w, h, metrics));
            if res.is_ok() {
                *target
                    .app_handle()
                    .state::<CurrentRegionLogical>()
                    .0
                    .lock()
                    .unwrap() = if matches!(mode, Mode::Hidden) {
                    (0.0, 0.0, 14.0)
                } else {
                    (w, h, mode_corner_radius(mode))
                };
            }
            let _ = send.send(res);
        })
        .map_err(|e| e.to_string())?;
    receive.await.map_err(|e| e.to_string())??;
    Ok(())
}

/// Lightweight display-topology watchdog that detects plugging/unplugging a 2nd monitor,
/// primary display switches, resolution/DPI changes, or taskbar shifts, and re-anchors Peek.
pub fn start_monitor_watchdog(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_monitors_sig: Option<String> = None;
        let mut last_scale_milli: Option<i32> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let Some(window) = app.get_webview_window("main") else {
                continue;
            };
            let pref_mon = app
                .state::<PreferencesState>()
                .0
                .lock()
                .unwrap()
                .monitor_name
                .clone();
            if let Ok(monitors) = window.available_monitors() {
                let sig = monitors
                    .iter()
                    .map(|m| {
                        let p = m.position();
                        let s = m.size();
                        format!(
                            "{}:{},{}:{}x{}:{}",
                            m.name().map(String::as_str).unwrap_or(""),
                            p.x,
                            p.y,
                            s.width,
                            s.height,
                            (m.scale_factor() * 1000.0).round() as i32
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                if let Some(prev) = &last_monitors_sig {
                    if prev != &sig {
                        let _ = window.emit("monitors-changed", ());
                    }
                }
                last_monitors_sig = Some(sig);
            }
            let Ok(metrics) = monitor_metrics(&window, &pref_mon) else {
                continue;
            };
            let (pos, stage_size) = stage_physical_bounds(metrics);
            let scale_milli = (metrics.scale * 1000.0).round() as i32;
            let scale_changed = last_scale_milli.is_some_and(|prev| prev != scale_milli);
            last_scale_milli = Some(scale_milli);

            #[cfg(windows)]
            let rect_drifted = crate::windows::window_rect(&window)
                .map(|(l, t, r, b)| {
                    l != pos.x
                        || t != pos.y
                        || (r - l) != stage_size.width as i32
                        || (b - t) != stage_size.height as i32
                })
                .unwrap_or(false);
            #[cfg(not(windows))]
            let rect_drifted = {
                let _ = (pos, stage_size);
                false
            };

            if rect_drifted || scale_changed {
                let _ = reanchor(&app).await;
            }
        }
    });
}

#[tauri::command]
pub fn list_monitors(window: WebviewWindow) -> Result<Vec<MonitorInfo>, String> {
    let primary_name = window
        .primary_monitor()
        .ok()
        .flatten()
        .and_then(|m| m.name().cloned());
    let monitors = window.available_monitors().map_err(|e| e.to_string())?;
    Ok(monitors
        .into_iter()
        .enumerate()
        .map(|(index, m)| {
            let device_name = m.name().cloned().unwrap_or_default();
            let is_primary = primary_name.as_deref() == Some(device_name.as_str())
                || (m.position().x == 0 && m.position().y == 0);
            let short = device_name.trim_start_matches(r"\\.\").to_string();
            let name = if short.is_empty() {
                format!("Display {}", index + 1)
            } else if is_primary {
                format!("{} (Primary)", short)
            } else {
                short
            };
            let pos = m.position();
            let sz = m.size();
            let work = m.work_area();
            MonitorInfo {
                name,
                device_name,
                is_primary,
                x: pos.x,
                y: pos.y,
                width: sz.width,
                height: sz.height,
                work_x: work.position.x,
                work_y: work.position.y,
                work_width: work.size.width,
                work_height: work.size.height,
                scale: m.scale_factor(),
            }
        })
        .collect())
}

async fn apply_region_frame(
    window: &WebviewWindow,
    token: u64,
    stage_size: PhysicalSize<u32>,
    scale: f64,
    w: f64,
    h: f64,
    r: f64,
) -> Result<bool, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(false));
                return;
            }
            #[cfg(windows)]
            let res = if w < 2.0 || h < 2.0 {
                crate::windows::clear_island_region(&target).map(|_| true)
            } else {
                let ear_log = animated_ear_logical(h);
                let rw = even_px((w + 2.0 * ear_log) * scale).min(stage_size.width);
                let rh = ((h * scale).round() as u32).clamp(2, stage_size.height);
                let ear_px = (ear_log * scale).round() as i32;
                crate::windows::set_island_region(
                    &target,
                    stage_size.width,
                    rw,
                    rh,
                    scale,
                    r.max(8.0),
                    ear_px,
                    true,
                )
                .map(|_| true)
            };
            #[cfg(not(windows))]
            let res = {
                let _ = (stage_size, scale, w, h, r);
                Ok(true)
            };
            if matches!(res, Ok(true)) {
                *target
                    .app_handle()
                    .state::<CurrentRegionLogical>()
                    .0
                    .lock()
                    .unwrap() = if w < 2.0 || h < 2.0 {
                    (0.0, 0.0, 14.0)
                } else {
                    (w, h, r)
                };
            }
            let _ = send.send(res);
        })
        .map_err(|error| error.to_string())?;
    receive.await.map_err(|error| error.to_string())?
}

async fn animate_region_to(
    window: &WebviewWindow,
    token: u64,
    stage_size: PhysicalSize<u32>,
    scale: f64,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    duration_ms: u64,
) -> Result<bool, String> {
    if duration_ms == 0 || ((from.0 - to.0).abs() < 1.0 && (from.1 - to.1).abs() < 1.0) {
        return apply_region_frame(window, token, stage_size, scale, to.0, to.1, to.2).await;
    }
    let start = Instant::now();
    let dur = Duration::from_millis(duration_ms);
    loop {
        if window.state::<Transition>().0.load(Ordering::SeqCst) != token {
            return Ok(false);
        }
        let elapsed = start.elapsed();
        let p = (elapsed.as_secs_f64() / dur.as_secs_f64()).clamp(0.0, 1.0);
        let e = ease_out_quart(p);
        let cur_w = from.0 + (to.0 - from.0) * e;
        let cur_h = from.1 + (to.1 - from.1) * e;
        let cur_r = from.2 + (to.2 - from.2) * e;
        let keep_going =
            apply_region_frame(window, token, stage_size, scale, cur_w, cur_h, cur_r).await?;
        if !keep_going {
            return Ok(false);
        }
        if p >= 1.0 {
            return Ok(true);
        }
        #[cfg(windows)]
        let _ = tokio::task::spawn_blocking(crate::windows::wait_for_vsync).await;
        #[cfg(not(windows))]
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
}

/// Phase 1 of native region transition: shrink `SetWindowRgn` to `safe_pre_paint_region` while
/// React still renders the outgoing `.notch-shell`, guaranteeing `SetWindowRgn ⊆ painted`.
#[tauri::command]
pub async fn prepare_island_transition(
    window: WebviewWindow,
    mode: Mode,
    target_width: Option<f64>,
    target_height: Option<f64>,
    focus: Option<bool>,
    animate: Option<bool>,
) -> Result<PrepareTransitionResult, String> {
    let app = window.app_handle().clone();
    let (preferred_monitor, preset) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (prefs.monitor_name.clone(), prefs.size_preset)
    };
    let (next_w, next_h) = resolve_logical_size(mode, preset, target_width, target_height);
    let next_r = mode_corner_radius(mode);
    *app.state::<CurrentMode>().0.lock().unwrap() = mode;
    *app.state::<CurrentLogicalSize>().0.lock().unwrap() = (next_w, next_h);

    let expanded = matches!(mode, Mode::Expanded);
    let should_focus = expanded && focus.unwrap_or(true);
    if expanded {
        if let Some(wd) = app.try_state::<ExpandedWatchdog>() {
            wd.0.notify_one();
        }
    }
    if should_focus {
        #[cfg(windows)]
        {
            let hwnds = crate::windows::peek_hwnds(&app);
            app.state::<crate::windows::ForegroundTracker>()
                .record_if_external(&hwnds);
        }
    }

    let token = window
        .state::<Transition>()
        .0
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let fs_active = app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
    let user_hidden = app.state::<UserHidden>().0.load(Ordering::Relaxed);
    let overlay_active = app
        .try_state::<crate::capture::CaptureState>()
        .is_some_and(|c| c.is_overlay_active());
    #[cfg(windows)]
    let drag_active = crate::drop_catcher::is_external_file_drag_active();
    #[cfg(not(windows))]
    let drag_active = false;
    let metrics = monitor_metrics(&window, &preferred_monitor)?;
    let (stage_size, effective_scale) = resolved_stage_and_scale_async(&window, metrics).await?;
    let do_animate = animate.unwrap_or(true);

    let cur = *app.state::<CurrentRegionLogical>().0.lock().unwrap();
    let (safe_w, safe_h) = safe_pre_paint_region(
        (cur.0, cur.1),
        (next_w, next_h),
        matches!(mode, Mode::Hidden),
    );

    if cur.0 > safe_w + 0.5 || cur.1 > safe_h + 0.5 {
        let dur = if do_animate {
            transition_duration_ms((cur.0, cur.1), (safe_w, safe_h), false)
        } else {
            0
        };
        let to_target = if matches!(mode, Mode::Hidden) {
            (safe_w.max(cur.0.min(120.0)), 0.0, 14.0)
        } else {
            (safe_w, safe_h, next_r)
        };
        let still_active = animate_region_to(
            &window,
            token,
            stage_size,
            effective_scale,
            cur,
            to_target,
            dur,
        )
        .await?;
        if !still_active {
            return Ok(PrepareTransitionResult {
                token,
                defer_region: false,
            });
        }
    }

    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(PrepareTransitionResult {
                    token,
                    defer_region: false,
                }));
                return;
            }
            if matches!(mode, Mode::Hidden) {
                #[cfg(windows)]
                let res: Result<(), String> = (|| {
                    crate::windows::clear_island_region(&target)?;
                    crate::windows::enforce_frameless_popup(&target, false)?;
                    if fs_active || user_hidden {
                        let _ =
                            crate::windows::set_island_window_visible_raw(&target, false, false)?;
                    }
                    Ok(())
                })();
                #[cfg(not(windows))]
                let res: Result<(), String> = target
                    .set_focusable(false)
                    .map_err(|error| error.to_string());
                if res.is_ok() {
                    *target
                        .app_handle()
                        .state::<CurrentRegionLogical>()
                        .0
                        .lock()
                        .unwrap() = (0.0, 0.0, 14.0);
                }
                let _ = send.send(res.map(|_| PrepareTransitionResult {
                    token,
                    defer_region: false,
                }));
                return;
            }

            #[cfg(windows)]
            let res: Result<bool, String> = (|| {
                let woke_from_hidden = if !user_hidden && !overlay_active {
                    crate::windows::set_island_window_visible_raw(
                        &target,
                        true,
                        !drag_active && (fs_active || !matches!(mode, Mode::Idle)),
                    )?
                } else {
                    false
                };
                if woke_from_hidden {
                    *target
                        .app_handle()
                        .state::<CurrentRegionLogical>()
                        .0
                        .lock()
                        .unwrap() = (0.0, 0.0, 14.0);
                }
                crate::windows::enforce_frameless_popup(&target, should_focus)?;
                if should_focus {
                    target.set_focus().map_err(|error| error.to_string())?;
                }
                let already_at_target = !woke_from_hidden
                    && (safe_w - next_w).abs() < 0.5
                    && (safe_h - next_h).abs() < 0.5;
                if already_at_target {
                    apply_settled_region(&target, mode, next_w, next_h, metrics)?;
                    *target
                        .app_handle()
                        .state::<CurrentRegionLogical>()
                        .0
                        .lock()
                        .unwrap() = (next_w, next_h, next_r);
                    Ok(false)
                } else {
                    Ok(true)
                }
            })();
            #[cfg(not(windows))]
            let res: Result<bool, String> = (|| {
                target
                    .set_focusable(should_focus)
                    .map_err(|error| error.to_string())?;
                if should_focus {
                    target.set_focus().map_err(|error| error.to_string())?;
                }
                let already_at_target =
                    (safe_w - next_w).abs() < 0.5 && (safe_h - next_h).abs() < 0.5;
                if already_at_target {
                    apply_settled_region(&target, mode, next_w, next_h, metrics)?;
                    *target
                        .app_handle()
                        .state::<CurrentRegionLogical>()
                        .0
                        .lock()
                        .unwrap() = (next_w, next_h, next_r);
                    Ok(false)
                } else {
                    Ok(true)
                }
            })();
            let _ = send.send(res.map(|defer_region| PrepareTransitionResult {
                token,
                defer_region,
            }));
        })
        .map_err(|error| error.to_string())?;

    receive.await.map_err(|error| error.to_string())?
}

/// Phase 2: After React + WebView2 have painted the full target `.notch-shell`, smoothly expand
/// `SetWindowRgn` to the target dimensions and snap the final concave-ear region.
#[tauri::command]
pub async fn reveal_island_region(
    window: WebviewWindow,
    mode: Mode,
    target_width: Option<f64>,
    target_height: Option<f64>,
    token: u64,
    animate: Option<bool>,
) -> Result<bool, String> {
    if matches!(mode, Mode::Hidden) {
        return Ok(false);
    }
    let app = window.app_handle().clone();
    let (preferred_monitor, preset) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (prefs.monitor_name.clone(), prefs.size_preset)
    };
    let metrics = monitor_metrics(&window, &preferred_monitor)?;
    let (stage_size, effective_scale) = resolved_stage_and_scale_async(&window, metrics).await?;
    let (next_w, next_h) = resolve_logical_size(mode, preset, target_width, target_height);
    let next_r = mode_corner_radius(mode);
    let do_animate = animate.unwrap_or(true);

    let cur = *app.state::<CurrentRegionLogical>().0.lock().unwrap();
    let start = if cur.0 < 4.0 || cur.1 < 2.0 {
        (next_w.min(140.0), 8.0, next_r.min(16.0))
    } else {
        cur
    };
    if start.0 < next_w - 0.5 || start.1 < next_h - 0.5 {
        let dur = if do_animate {
            transition_duration_ms((start.0, start.1), (next_w, next_h), true)
        } else {
            0
        };
        let still_active = animate_region_to(
            &window,
            token,
            stage_size,
            effective_scale,
            start,
            (next_w, next_h, next_r),
            dur,
        )
        .await?;
        if !still_active {
            return Ok(false);
        }
    }

    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(false));
                return;
            }
            let res = apply_settled_region(&target, mode, next_w, next_h, metrics).map(|_| true);
            if res.is_ok() {
                *target
                    .app_handle()
                    .state::<CurrentRegionLogical>()
                    .0
                    .lock()
                    .unwrap() = (next_w, next_h, next_r);
            }
            let _ = send.send(res);
        })
        .map_err(|error| error.to_string())?;

    receive.await.map_err(|error| error.to_string())?
}

/// Phase 2 of GPU-driven spring transition: snap only the HWND region tightly around the settled notch.
#[tauri::command]
pub async fn settle_island_transition(
    window: WebviewWindow,
    mode: Mode,
    target_width: Option<f64>,
    target_height: Option<f64>,
    token: u64,
) -> Result<bool, String> {
    let app = window.app_handle().clone();
    let (preferred_monitor, preset) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (prefs.monitor_name.clone(), prefs.size_preset)
    };
    let metrics = monitor_metrics(&window, &preferred_monitor)?;
    let (next_w, next_h) = resolve_logical_size(mode, preset, target_width, target_height);
    let expanded = matches!(mode, Mode::Expanded);
    #[cfg(windows)]
    let drag_active = crate::drop_catcher::is_external_file_drag_active();
    #[cfg(not(windows))]
    let drag_active = false;
    let focusable = expanded && !drag_active;
    let fs_active = app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
    let user_hidden = app.state::<UserHidden>().0.load(Ordering::Relaxed);

    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(false));
                return;
            }
            #[cfg(windows)]
            let res = crate::windows::enforce_frameless_popup(&target, focusable)
                .and_then(|_| apply_settled_region(&target, mode, next_w, next_h, metrics))
                .and_then(|_| {
                    if matches!(mode, Mode::Hidden) && (fs_active || user_hidden) {
                        let _ =
                            crate::windows::set_island_window_visible_raw(&target, false, false)?;
                    }
                    Ok(true)
                });
            #[cfg(not(windows))]
            let res = apply_settled_region(&target, mode, next_w, next_h, metrics).and_then(|_| {
                target
                    .set_focusable(focusable)
                    .map_err(|error| error.to_string())?;
                Ok(true)
            });
            if matches!(res, Ok(true)) {
                *target
                    .app_handle()
                    .state::<CurrentRegionLogical>()
                    .0
                    .lock()
                    .unwrap() = if matches!(mode, Mode::Hidden) {
                    (0.0, 0.0, 14.0)
                } else {
                    (next_w, next_h, mode_corner_radius(mode))
                };
            }
            let _ = send.send(res);
        })
        .map_err(|error| error.to_string())?;

    receive.await.map_err(|error| error.to_string())?
}

/// Immediate snap command kept for reanchoring and synchronous callers.
#[tauri::command]
pub async fn set_island_mode(
    window: WebviewWindow,
    mode: Mode,
    animate: bool,
) -> Result<bool, String> {
    let _ = animate;
    let app = window.app_handle().clone();
    let (preferred_monitor, preset) = {
        let prefs_state = app.state::<PreferencesState>();
        let prefs = prefs_state.0.lock().unwrap();
        (prefs.monitor_name.clone(), prefs.size_preset)
    };
    let (w, h) = resolve_logical_size(mode, preset, None, None);
    let metrics = monitor_metrics(&window, &preferred_monitor)?;
    let expanded = matches!(mode, Mode::Expanded);
    if expanded {
        if let Some(wd) = app.try_state::<ExpandedWatchdog>() {
            wd.0.notify_one();
        }
        #[cfg(windows)]
        {
            let hwnds = crate::windows::peek_hwnds(&app);
            app.state::<crate::windows::ForegroundTracker>()
                .record_if_external(&hwnds);
        }
    }
    *app.state::<CurrentMode>().0.lock().unwrap() = mode;
    *app.state::<CurrentLogicalSize>().0.lock().unwrap() = (w, h);
    let token = window
        .state::<Transition>()
        .0
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let fs_active = app.state::<FullscreenActive>().0.load(Ordering::Relaxed);
    let user_hidden = app.state::<UserHidden>().0.load(Ordering::Relaxed);
    let overlay_active = app
        .try_state::<crate::capture::CaptureState>()
        .is_some_and(|c| c.is_overlay_active());
    #[cfg(windows)]
    let drag_active = crate::drop_catcher::is_external_file_drag_active();
    #[cfg(not(windows))]
    let drag_active = false;

    let (send, receive) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if target.state::<Transition>().0.load(Ordering::SeqCst) != token {
                let _ = send.send(Ok(false));
                return;
            }
            #[cfg(windows)]
            let result = {
                let vis_res = if !matches!(mode, Mode::Hidden) && !user_hidden && !overlay_active {
                    crate::windows::set_island_window_visible_raw(
                        &target,
                        true,
                        !drag_active && (fs_active || !matches!(mode, Mode::Idle)),
                    )
                    .map(|_| ())
                } else {
                    Ok(())
                };
                vis_res
                    .and_then(|_| crate::windows::enforce_frameless_popup(&target, expanded))
                    .and_then(|_| apply_settled_region(&target, mode, w, h, metrics))
                    .and_then(|_| {
                        if matches!(mode, Mode::Hidden) && (fs_active || user_hidden) {
                            let _ = crate::windows::set_island_window_visible_raw(
                                &target, false, false,
                            )?;
                        } else if expanded {
                            target.set_focus().map_err(|error| error.to_string())?;
                        }
                        Ok(true)
                    })
            };
            #[cfg(not(windows))]
            let result = apply_settled_region(&target, mode, w, h, metrics).and_then(|_| {
                target
                    .set_focusable(expanded)
                    .map_err(|error| error.to_string())?;
                if expanded {
                    target.set_focus().map_err(|error| error.to_string())?;
                }
                Ok(true)
            });
            if matches!(result, Ok(true)) {
                *target
                    .app_handle()
                    .state::<CurrentRegionLogical>()
                    .0
                    .lock()
                    .unwrap() = if matches!(mode, Mode::Hidden) {
                    (0.0, 0.0, 14.0)
                } else {
                    (w, h, mode_corner_radius(mode))
                };
            }
            let _ = send.send(result);
        })
        .map_err(|error| error.to_string())?;
    receive.await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_stage_keeps_exact_center_parity_across_scales() {
        for scale in [1.0_f64, 1.25, 1.5, 2.0] {
            let m = MonitorMetrics {
                left: 0,
                work_width: 1920,
                work_height: 1032,
                top: 0,
                scale,
            };
            let (stage_pos, stage_sz) = stage_physical_bounds(m);
            assert_eq!(stage_sz.width % 2, 0);
            let stage_mid = stage_pos.x + (stage_sz.width as i32) / 2;
            assert_eq!(stage_mid, 960);

            for mode in [
                Mode::Idle,
                Mode::Lyrics,
                Mode::CompactBadge,
                Mode::Preview,
                Mode::Expanded,
            ] {
                let (w, h) = logical_dimensions(mode, SizePreset::Standard);
                let (rw, rh, _) = region_physical_size(mode, w, h, m, stage_sz);
                assert_eq!(rw % 2, 0);
                let (l, r, b) = centered_stage_region_rect(stage_sz.width, rw, rh);
                let region_mid = stage_pos.x + (l + r) / 2;
                assert_eq!(region_mid, 960);
                assert!(b >= 2);
            }
        }
    }

    #[test]
    fn safe_pre_paint_region_never_exceeds_outgoing_or_incoming_bounds() {
        // Pure grow (Hidden -> Expanded) stays at 0x0 until React paints
        assert_eq!(
            safe_pre_paint_region((0.0, 0.0), (564.0, 230.0), false),
            (0.0, 0.0)
        );
        // Pure shrink (Expanded -> Hidden) shrinks to 0x0 before React unmounts
        assert_eq!(
            safe_pre_paint_region((564.0, 230.0), (120.0, 0.0), true),
            (0.0, 0.0)
        );
        // Mixed resize (Music 564x230 -> Settings 504x424) clamps to intersection 504x230
        assert_eq!(
            safe_pre_paint_region((564.0, 230.0), (504.0, 424.0), false),
            (504.0, 230.0)
        );
        assert!((ease_out_quart(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out_quart(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out_quart(0.5) > 0.9);
    }

    #[test]
    fn animated_ear_stays_inside_painted_concave_ear_bounds() {
        let painted_w = 504.0_f64;
        let painted_ear = EAR_LOGICAL_PX;
        let left_boundary = |w: f64, ear: f64, y: f64| -> f64 {
            let dy = (ear - y).max(0.0);
            -(w / 2.0 + ear) + (ear * ear - dy * dy).max(0.0).sqrt()
        };

        for (w, h) in [
            (120.0, 12.0),
            (180.0, 16.0),
            (260.0, 32.0),
            (496.0, 200.0),
            (504.0, 320.0),
        ] {
            let ear_cur = animated_ear_logical(h);
            assert!(ear_cur <= painted_ear + 1e-6);
            let steps = 20;
            for i in 0..=steps {
                let y = ear_cur * (i as f64 / steps as f64);
                let x_cur = left_boundary(w, ear_cur, y);
                let x_painted = left_boundary(painted_w, painted_ear, y);
                assert!(
                    x_cur >= x_painted - 1e-6,
                    "w={w} h={h} y={y}: x_cur={x_cur} < x_painted={x_painted}"
                );
            }
        }
        assert_eq!(animated_ear_logical(8.0), 0.0);
        let d_small = transition_duration_ms((240.0, 32.0), (260.0, 32.0), true);
        let d_large_grow = transition_duration_ms((240.0, 32.0), (504.0, 360.0), true);
        let d_large_shrink = transition_duration_ms((504.0, 360.0), (240.0, 32.0), false);
        assert!((95..=185).contains(&d_small));
        assert_eq!(d_large_grow, 185);
        assert_eq!(d_large_shrink, 145);
    }

    #[test]
    fn stage_bounds_handles_mixed_dpi_negative_origin_and_odd_work_area() {
        for (left, top, work_width, work_height, scale) in [
            (-1920, 0, 1920, 1040, 1.0_f64),
            (1920, -240, 2560, 1400, 1.25_f64),
            (0, -1080, 1920, 1080, 1.5_f64),
            (0, 0, 1365, 728, 1.25_f64), // odd work_width
            (-2560, 0, 2560, 1440, 2.0_f64),
        ] {
            let m = MonitorMetrics {
                left,
                top,
                work_width,
                work_height,
                scale,
            };
            let (pos, sz) = stage_physical_bounds(m);
            assert_eq!(sz.width % 2, 0);
            assert!(sz.width <= work_width as u32);
            assert!(sz.height <= work_height as u32);
            assert_eq!(pos.y, top);
            let expected_mid = left + work_width / 2;
            let actual_mid = pos.x + (sz.width as i32) / 2;
            assert!((actual_mid - expected_mid).abs() <= 1);
        }
    }
}
