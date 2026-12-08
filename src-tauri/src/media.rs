use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, ImageReader};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    future::IntoFuture,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager, WebviewWindow};
use tokio::sync::{watch, Notify, Semaphore};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as SessionManager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    },
    Storage::Streams::DataReader,
};

use crate::lyrical::{
    artist_matches, clean_artist, clean_title, http_get_bytes_capped, paced_provider_get,
    title_key, url_encode, ProviderId,
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(4);
const ARTWORK_RETRY_INTERVAL: Duration = Duration::from_millis(700);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_ARTWORK_SIZE: usize = 8 * 1024 * 1024;
const MAX_ONLINE_ARTWORK_BYTES: usize = 3 * 1024 * 1024;
const MAX_ARTWORK_RETRY_ATTEMPTS: u8 = 6;
const MAX_CACHE_BYTES: u64 = 50 * 1024 * 1024;
const NEGATIVE_CACHE_MAX_ENTRIES: usize = 256;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_CONCURRENT_ONLINE_FETCHES: usize = 2;
const TICKS_PER_SECOND: f64 = 10_000_000.0;
const WINRT_EPOCH_OFFSET: f64 = 11_644_473_600.0;

#[derive(Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum Snapshot {
    Empty,
    Unavailable,
    Ready { track: Track },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSessionSummary {
    pub source_id: String,
    pub name: String,
    pub is_current: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Track {
    session_id: u64,
    source_id: String,
    title: String,
    artist: String,
    album: String,
    artwork: Option<String>,
    artwork_unchanged: bool,
    playing: bool,
    can_play_pause: bool,
    can_previous: bool,
    can_next: bool,
    can_seek: bool,
    position_seconds: f64,
    duration_seconds: f64,
    rate: f64,
    sampled_at_ms: f64,
    sessions: Vec<MediaSessionSummary>,
}

#[derive(Clone)]
struct ActiveSession {
    id: u64,
    session: Session,
    source_id: String,
}

#[derive(Clone)]
struct OnlineFallbackGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    negative_cache: Arc<Mutex<HashMap<String, Instant>>>,
    semaphore: Arc<Semaphore>,
}

impl Default for OnlineFallbackGuard {
    fn default() -> Self {
        Self {
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            negative_cache: Arc::new(Mutex::new(HashMap::new())),
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_ONLINE_FETCHES)),
        }
    }
}

impl OnlineFallbackGuard {
    fn is_negatively_cached(&self, key: &str) -> bool {
        let mut map = self.negative_cache.lock().unwrap();
        if let Some(&ts) = map.get(key) {
            if ts.elapsed() < NEGATIVE_CACHE_TTL {
                return true;
            }
            map.remove(key);
        }
        false
    }

    fn record_miss(&self, key: String) {
        let mut map = self.negative_cache.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, ts| now.saturating_duration_since(*ts) < NEGATIVE_CACHE_TTL);
        if map.len() >= NEGATIVE_CACHE_MAX_ENTRIES {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(key, now);
    }

    fn try_begin(&self, key: &str) -> Option<InFlightRelease> {
        if self.is_negatively_cached(key) {
            return None;
        }
        let mut set = self.in_flight.lock().unwrap();
        if !set.insert(key.to_string()) {
            return None;
        }
        Some(InFlightRelease {
            key: key.to_string(),
            in_flight: self.in_flight.clone(),
        })
    }
}

struct InFlightRelease {
    key: String,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl Drop for InFlightRelease {
    fn drop(&mut self) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&self.key);
        }
    }
}

struct ArtworkCache {
    key: Option<(String, String, String)>,
    url: Option<String>,
    rev: u64,
    generation: u64,
    native_loaded: bool,
    attempts: u8,
    next_retry: Option<Instant>,
    fallback_started: bool,
    pending_fallback: Arc<Mutex<Option<(u64, String)>>>,
}

impl Default for ArtworkCache {
    fn default() -> Self {
        Self {
            key: None,
            url: None,
            rev: 1,
            generation: 0,
            native_loaded: false,
            attempts: 0,
            next_retry: None,
            fallback_started: false,
            pending_fallback: Arc::new(Mutex::new(None)),
        }
    }
}

struct SessionWatch {
    active: ActiveSession,
    media_token: Option<i64>,
    playback_token: Option<i64>,
    timeline_token: Option<i64>,
    artwork: ArtworkCache,
}

impl SessionWatch {
    fn new(active: ActiveSession, wake: &Arc<Notify>) -> Self {
        let media_wake = wake.clone();
        let playback_wake = wake.clone();
        let timeline_wake = wake.clone();
        Self {
            media_token: active
                .session
                .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    media_wake.notify_one();
                    Ok(())
                }))
                .ok(),
            playback_token: active
                .session
                .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    playback_wake.notify_one();
                    Ok(())
                }))
                .ok(),
            timeline_token: active
                .session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    timeline_wake.notify_one();
                    Ok(())
                }))
                .ok(),
            active,
            artwork: ArtworkCache::default(),
        }
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        let session = &self.active.session;
        if let Some(token) = self.media_token {
            let _ = session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_token {
            let _ = session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline_token {
            let _ = session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

struct ManagerWatch {
    manager: SessionManager,
    current_token: Option<i64>,
    sessions_token: Option<i64>,
}

impl ManagerWatch {
    fn new(manager: SessionManager, wake: &Arc<Notify>) -> Self {
        let current_wake = wake.clone();
        let sessions_wake = wake.clone();
        Self {
            current_token: manager
                .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
                    current_wake.notify_one();
                    Ok(())
                }))
                .ok(),
            sessions_token: manager
                .SessionsChanged(&TypedEventHandler::new(move |_, _| {
                    sessions_wake.notify_one();
                    Ok(())
                }))
                .ok(),
            manager,
        }
    }
}

impl Drop for ManagerWatch {
    fn drop(&mut self) {
        if let Some(token) = self.current_token {
            let _ = self.manager.RemoveCurrentSessionChanged(token);
        }
        if let Some(token) = self.sessions_token {
            let _ = self.manager.RemoveSessionsChanged(token);
        }
    }
}

#[derive(Clone)]
pub struct MediaState {
    enabled: watch::Sender<bool>,
    current: Arc<Mutex<Option<ActiveSession>>>,
    preferred_source: Arc<Mutex<String>>,
    wake: Arc<Notify>,
}

pub fn start(window: WebviewWindow) -> MediaState {
    let (enabled, mut activity) = watch::channel(false);
    let current = Arc::new(Mutex::new(None));
    let preferred_source = Arc::new(Mutex::new(String::new()));
    let wake = Arc::new(Notify::new());
    let worker_current = current.clone();
    let worker_preferred = preferred_source.clone();
    let worker_wake = wake.clone();
    let cache_dir = window
        .app_handle()
        .path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("artwork_cache"));
    let online_guard = OnlineFallbackGuard::default();
    tauri::async_runtime::spawn(async move {
        let mut next_id = 0;
        while activity.wait_for(|enabled| *enabled).await.is_ok() {
            tokio::select! {
                biased;
                _ = activity.wait_for(|enabled| !*enabled) => {}
                _ = monitor(
                    &window,
                    &worker_current,
                    &worker_preferred,
                    &worker_wake,
                    &cache_dir,
                    &online_guard,
                    &mut next_id,
                ) => {}
            }
            *worker_current.lock().unwrap() = None;
        }
    });
    MediaState {
        enabled,
        current,
        preferred_source,
        wake,
    }
}

#[tauri::command]
pub fn watch_media(state: tauri::State<'_, MediaState>, enabled: bool) {
    state.enabled.send_replace(enabled);
}

#[tauri::command]
pub fn select_media_session(state: tauri::State<'_, MediaState>, source_id: String) {
    *state.preferred_source.lock().unwrap() = source_id;
    state.wake.notify_one();
}

fn friendly_source_name(source_id: &str) -> String {
    if let Ok(info) = windows::ApplicationModel::AppInfo::GetFromAppUserModelId(
        &windows::core::HSTRING::from(source_id),
    ) {
        if let Ok(display) = info.DisplayInfo() {
            if let Ok(name) = display.DisplayName() {
                let s = name.to_string_lossy();
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
    }
    let tail = source_id
        .rsplit(['\\', '/', '!'])
        .next()
        .unwrap_or(source_id)
        .trim_end_matches(".exe");
    match tail.to_lowercase().as_str() {
        "chrome" => "Google Chrome".into(),
        "msedge" => "Microsoft Edge".into(),
        "firefox" => "Firefox".into(),
        "spotify" => "Spotify".into(),
        "vlc" => "VLC".into(),
        "" => "Media player".into(),
        _ => tail.to_string(),
    }
}

fn pick_session_and_list(
    manager: &SessionManager,
    preferred_source: &str,
) -> (Option<(Session, String)>, Vec<MediaSessionSummary>) {
    let current_session = manager.GetCurrentSession().ok();
    let current_source = current_session
        .as_ref()
        .and_then(|s| s.SourceAppUserModelId().ok())
        .map(|s| s.to_string_lossy());

    let mut summaries = Vec::new();
    let mut preferred_match: Option<(Session, String)> = None;

    if let Ok(sessions) = manager.GetSessions() {
        for session in sessions {
            let sid = session
                .SourceAppUserModelId()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            if sid.is_empty() {
                continue;
            }
            if !preferred_source.is_empty() && sid == preferred_source && preferred_match.is_none()
            {
                preferred_match = Some((session, sid.clone()));
            }
            if !summaries
                .iter()
                .any(|s: &MediaSessionSummary| s.source_id == sid)
            {
                summaries.push(MediaSessionSummary {
                    is_current: current_source.as_deref() == Some(sid.as_str()),
                    name: friendly_source_name(&sid),
                    source_id: sid,
                });
            }
        }
    }

    let chosen = preferred_match.or_else(|| {
        current_session.map(|s| {
            let sid = s
                .SourceAppUserModelId()
                .map(|v| v.to_string_lossy())
                .unwrap_or_default();
            (s, sid)
        })
    });
    (chosen, summaries)
}

async fn monitor(
    window: &WebviewWindow,
    current: &Mutex<Option<ActiveSession>>,
    preferred_source: &Mutex<String>,
    wake: &Arc<Notify>,
    cache_dir: &Option<PathBuf>,
    online_guard: &OnlineFallbackGuard,
    next_id: &mut u64,
) {
    let manager = loop {
        if let Ok(request) = SessionManager::RequestAsync() {
            if let Ok(Ok(manager)) =
                tokio::time::timeout(REQUEST_TIMEOUT, request.into_future()).await
            {
                break ManagerWatch::new(manager, wake);
            }
        }
        let _ = window.emit("media-update", Snapshot::Unavailable);
        tokio::time::sleep(REFRESH_INTERVAL).await;
    };
    let mut watched: Option<SessionWatch> = None;
    let mut last_emitted_artwork: Option<(u64, u64)> = None;

    loop {
        let preferred = preferred_source.lock().unwrap().clone();
        let (chosen, sessions) = pick_session_and_list(&manager.manager, &preferred);
        let chosen_session = chosen.as_ref().map(|(s, _)| s);
        if watched.as_ref().map(|watch| &watch.active.session) != chosen_session {
            watched = chosen.map(|(session, source_id)| {
                *next_id += 1;
                SessionWatch::new(
                    ActiveSession {
                        id: *next_id,
                        session,
                        source_id,
                    },
                    wake,
                )
            });
            *current.lock().unwrap() = watched.as_ref().map(|watch| watch.active.clone());
            last_emitted_artwork = None;
        }
        let snapshot = match &mut watched {
            Some(watch) => {
                let track = read_track(
                    watch,
                    sessions,
                    cache_dir,
                    online_guard,
                    wake,
                    &mut last_emitted_artwork,
                )
                .await;
                Snapshot::Ready { track }
            }
            None => {
                last_emitted_artwork = None;
                Snapshot::Empty
            }
        };
        let _ = window.emit("media-update", snapshot);
        let wait_dur = match &watched {
            Some(w)
                if w.artwork.url.is_none()
                    && !w.artwork.native_loaded
                    && w.artwork.attempts < MAX_ARTWORK_RETRY_ATTEMPTS =>
            {
                ARTWORK_RETRY_INTERVAL
            }
            _ => REFRESH_INTERVAL,
        };
        let _ = tokio::time::timeout(wait_dur, wake.notified()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn read_track(
    watch: &mut SessionWatch,
    sessions: Vec<MediaSessionSummary>,
    cache_dir: &Option<PathBuf>,
    online_guard: &OnlineFallbackGuard,
    wake: &Arc<Notify>,
    last_emitted_artwork: &mut Option<(u64, u64)>,
) -> Track {
    let session = &watch.active.session;
    let properties = if let Ok(request) = session.TryGetMediaPropertiesAsync() {
        tokio::time::timeout(REQUEST_TIMEOUT, request.into_future())
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        None
    };
    let (title, artist, album) = properties
        .as_ref()
        .map(|properties| {
            (
                properties.Title().unwrap_or_default().to_string_lossy(),
                properties.Artist().unwrap_or_default().to_string_lossy(),
                properties
                    .AlbumTitle()
                    .unwrap_or_default()
                    .to_string_lossy(),
            )
        })
        .unwrap_or_default();
    let key = (title.clone(), artist.clone(), album.clone());
    if watch.artwork.key.as_ref() != Some(&key) {
        let cached = cache_dir
            .as_deref()
            .and_then(|dir| load_cached_artwork(dir, &title, &artist, &album));
        *watch.artwork.pending_fallback.lock().unwrap() = None;
        watch.artwork.key = Some(key);
        watch.artwork.url = cached;
        watch.artwork.generation = watch.artwork.generation.wrapping_add(1);
        watch.artwork.rev = watch.artwork.rev.wrapping_add(1);
        watch.artwork.native_loaded = false;
        watch.artwork.attempts = 0;
        watch.artwork.next_retry = Some(Instant::now());
        watch.artwork.fallback_started = false;
    }

    if !watch.artwork.native_loaded {
        let pending = watch.artwork.pending_fallback.lock().unwrap().take();
        if let Some((fb_gen, fb_url)) = pending {
            if fb_gen == watch.artwork.generation && watch.artwork.url.is_none() {
                watch.artwork.url = Some(fb_url);
                watch.artwork.rev = watch.artwork.rev.wrapping_add(1);
            }
        }
    }

    let retry_due = watch
        .artwork
        .next_retry
        .is_none_or(|deadline| Instant::now() >= deadline);
    if !watch.artwork.native_loaded
        && watch.artwork.attempts < MAX_ARTWORK_RETRY_ATTEMPTS
        && retry_due
    {
        watch.artwork.attempts += 1;
        watch.artwork.next_retry = Some(Instant::now() + ARTWORK_RETRY_INTERVAL);
        if let Some(properties) = &properties {
            if let Some((data_url, jpg_opt)) =
                tokio::time::timeout(Duration::from_millis(1500), read_artwork(properties))
                    .await
                    .ok()
                    .flatten()
            {
                if let (Some(dir), Some(jpg)) = (cache_dir.as_deref(), jpg_opt.as_ref()) {
                    save_cached_artwork(dir, &title, &artist, &album, jpg);
                }
                if watch.artwork.url.as_deref() != Some(data_url.as_str()) {
                    watch.artwork.url = Some(data_url);
                    watch.artwork.rev = watch.artwork.rev.wrapping_add(1);
                }
                watch.artwork.native_loaded = true;
            }
        }
    }

    if watch.artwork.url.is_none()
        && !watch.artwork.native_loaded
        && !watch.artwork.fallback_started
        && !title.trim().is_empty()
    {
        watch.artwork.fallback_started = true;
        if let Some(cache_key) = artwork_cache_filename(&title, &artist, &album) {
            if let Some(release) = online_guard.try_begin(&cache_key) {
                let slot = watch.artwork.pending_fallback.clone();
                let wake_ref = wake.clone();
                let dir_clone = cache_dir.clone();
                let guard_clone = online_guard.clone();
                let gen_id = watch.artwork.generation;
                let t = title.clone();
                let a = artist.clone();
                let al = album.clone();
                tauri::async_runtime::spawn(async move {
                    let _release = release;
                    let Ok(_permit) = guard_clone.semaphore.clone().acquire_owned().await else {
                        return;
                    };
                    match fetch_itunes_artwork(&t, &a, &al, dir_clone.as_deref()).await {
                        Some(data_url) => {
                            *slot.lock().unwrap() = Some((gen_id, data_url));
                            wake_ref.notify_one();
                        }
                        None => {
                            guard_clone.record_miss(cache_key);
                        }
                    }
                });
            }
        }
    }
    let info = session.GetPlaybackInfo().ok();
    let playing =
        info.as_ref().and_then(|info| info.PlaybackStatus().ok()) == Some(PlaybackStatus::Playing);
    let controls = info.as_ref().and_then(|info| info.Controls().ok());
    let rate = info
        .as_ref()
        .and_then(|info| info.PlaybackRate().ok())
        .and_then(|rate| rate.Value().ok())
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
        .unwrap_or(1.0);
    let sampled_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let (position_seconds, duration_seconds) = session
        .GetTimelineProperties()
        .ok()
        .map(|timeline| {
            let start = timeline.StartTime().unwrap_or_default().Duration as f64 / TICKS_PER_SECOND;
            let end = timeline.EndTime().unwrap_or_default().Duration as f64 / TICKS_PER_SECOND;
            let position =
                timeline.Position().unwrap_or_default().Duration as f64 / TICKS_PER_SECOND;
            let updated_at = timeline.LastUpdatedTime().unwrap_or_default().UniversalTime as f64
                / TICKS_PER_SECOND
                - WINRT_EPOCH_OFFSET;
            let elapsed = if playing && updated_at > 0.0 {
                (sampled_at - updated_at).max(0.0) * rate
            } else {
                0.0
            };
            let duration = (end - start).max(0.0);
            ((position - start + elapsed).clamp(0.0, duration), duration)
        })
        .unwrap_or_default();

    let current_art_tag = (watch.active.id, watch.artwork.rev);
    let artwork_unchanged = *last_emitted_artwork == Some(current_art_tag);
    let artwork_payload = if artwork_unchanged {
        None
    } else {
        *last_emitted_artwork = Some(current_art_tag);
        watch.artwork.url.clone()
    };

    Track {
        session_id: watch.active.id,
        source_id: watch.active.source_id.clone(),
        title,
        artist,
        album,
        artwork: artwork_payload,
        artwork_unchanged,
        playing,
        can_play_pause: controls.as_ref().is_some_and(|controls| {
            controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                || if playing {
                    controls.IsPauseEnabled().unwrap_or(false)
                } else {
                    controls.IsPlayEnabled().unwrap_or(false)
                }
        }),
        can_previous: controls
            .as_ref()
            .is_some_and(|controls| controls.IsPreviousEnabled().unwrap_or(false)),
        can_next: controls
            .as_ref()
            .is_some_and(|controls| controls.IsNextEnabled().unwrap_or(false)),
        can_seek: controls
            .as_ref()
            .is_some_and(|controls| controls.IsPlaybackPositionEnabled().unwrap_or(false)),
        position_seconds,
        duration_seconds,
        rate,
        sampled_at_ms: sampled_at * 1000.0,
        sessions,
    }
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in input.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn artwork_cache_filename_raw(title: &str, artist: &str, album: &str) -> Option<String> {
    let a = artist.trim().to_lowercase();
    let al = album.trim().to_lowercase();
    let t = title.trim().to_lowercase();
    if t.is_empty() && a.is_empty() && al.is_empty() {
        return None;
    }
    let second = if !al.is_empty() { al } else { t };
    Some(format!("{}.jpg", fnv1a_hex(&format!("{a}\n{second}"))))
}

fn artwork_cache_filename(title: &str, artist: &str, album: &str) -> Option<String> {
    let a = clean_artist(artist).to_lowercase();
    let al = album.trim().to_lowercase();
    let t = clean_title(title, artist).to_lowercase();
    if t.is_empty() && a.is_empty() && al.is_empty() {
        return None;
    }
    let second = if !al.is_empty() { al } else { t };
    Some(format!("{}.jpg", fnv1a_hex(&format!("{a}\n{second}"))))
}

fn read_valid_jpeg_data_url(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 4 || &bytes[..3] != b"\xFF\xD8\xFF" {
        return None;
    }
    let _ = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()));
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(bytes)))
}

fn load_cached_artwork(dir: &Path, title: &str, artist: &str, album: &str) -> Option<String> {
    if let Some(name) = artwork_cache_filename(title, artist, album) {
        if let Some(url) = read_valid_jpeg_data_url(&dir.join(name)) {
            return Some(url);
        }
    }
    if let Some(legacy_name) = artwork_cache_filename_raw(title, artist, album) {
        if let Some(url) = read_valid_jpeg_data_url(&dir.join(legacy_name)) {
            return Some(url);
        }
    }
    None
}

fn prune_artwork_cache(dir: &Path, max_bytes: u64, keep: Option<&Path>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("jpg") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let mtime = meta.modified().ok().unwrap_or(UNIX_EPOCH);
            Some((p, mtime, meta.len()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, _, sz)| *sz).sum();
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(_, t, _)| *t);
    for (p, _, sz) in files {
        if total <= max_bytes {
            break;
        }
        if keep.is_some_and(|k| k == p.as_path()) {
            continue;
        }
        if fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

fn save_cached_artwork(dir: &Path, title: &str, artist: &str, album: &str, jpeg_bytes: &[u8]) {
    let Some(name) = artwork_cache_filename(title, artist, album) else {
        return;
    };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let target = dir.join(name);
    let tmp = target.with_extension("tmp");
    if fs::write(&tmp, jpeg_bytes).is_ok() {
        let _ = fs::rename(&tmp, &target);
    }
    let _ = fs::remove_file(&tmp);

    prune_artwork_cache(dir, MAX_CACHE_BYTES, Some(&target));
}

fn detect_magic_mime(raw: &[u8]) -> Option<&'static str> {
    if raw.len() >= 8 && raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if raw.len() >= 3 && raw.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if raw.len() >= 12 && raw.starts_with(b"RIFF") && &raw[8..12] == b"WEBP" {
        Some("image/webp")
    } else if raw.len() >= 6 && (raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a")) {
        Some("image/gif")
    } else {
        None
    }
}

fn normalize_artwork_jpeg(raw: &[u8]) -> Option<Vec<u8>> {
    let img = ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let rgb = img.thumbnail(512, 512).to_rgb8();
    let mut out = Vec::new();
    let enc = JpegEncoder::new_with_quality(&mut out, 86);
    if rgb.write_with_encoder(enc).is_ok() && !out.is_empty() {
        Some(out)
    } else {
        None
    }
}

fn normalize_artwork_bytes(raw: &[u8]) -> Option<(String, Option<Vec<u8>>)> {
    if raw.is_empty() || raw.len() > MAX_ARTWORK_SIZE {
        return None;
    }
    if let Some(jpg) = normalize_artwork_jpeg(raw) {
        let data_url = format!("data:image/jpeg;base64,{}", STANDARD.encode(&jpg));
        return Some((data_url, Some(jpg)));
    }
    if raw.len() <= 512 * 1024 {
        if let Some(mime) = detect_magic_mime(raw) {
            return Some((format!("data:{mime};base64,{}", STANDARD.encode(raw)), None));
        }
    }
    None
}

fn norm_words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn upgrade_mzstatic_resolution(url: &str) -> String {
    if url.contains("100x100bb") {
        url.replace("100x100bb", "600x600bb")
    } else if url.contains("60x60bb") {
        url.replace("60x60bb", "600x600bb")
    } else {
        url.replace("100x100", "600x600")
    }
}

fn pick_itunes_artwork_url(body: &[u8], title: &str, artist: &str, album: &str) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let results = v.get("results")?.as_array()?;

    let cleaned_t = clean_title(title, artist);
    let cleaned_a = clean_artist(artist);
    let target_title_raw = title_key(title);
    let target_title_clean = title_key(&cleaned_t);
    let target_album = title_key(album);
    let title_words = norm_words(&cleaned_t);
    let artist_words = norm_words(&cleaned_a);

    let mut best_url: Option<String> = None;
    let mut best_score: i32 = i32::MIN;
    for item in results {
        let url = item
            .get("artworkUrl100")
            .or_else(|| item.get("artworkUrl60"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if url.is_empty() || parse_https_mzstatic_url(url).is_none() {
            continue;
        }
        let item_title_raw = item.get("trackName").and_then(Value::as_str).unwrap_or("");
        let item_artist_raw = item.get("artistName").and_then(Value::as_str).unwrap_or("");
        let item_album_raw = item
            .get("collectionName")
            .and_then(Value::as_str)
            .unwrap_or("");

        // Verify artist match first when we have an artist.
        let artist_ok = if cleaned_a.is_empty() {
            true
        } else {
            artist_matches(&cleaned_a, item_artist_raw) || artist_matches(artist, item_artist_raw)
        };
        if !artist_ok {
            continue;
        }

        let item_title_key = title_key(item_title_raw);
        let item_title_clean = title_key(&clean_title(item_title_raw, item_artist_raw));
        let item_album_key = title_key(item_album_raw);

        let exact_title = (!target_title_raw.is_empty() && item_title_key == target_title_raw)
            || (!target_title_clean.is_empty() && item_title_clean == target_title_clean);
        let album_match = !target_album.is_empty()
            && !item_album_key.is_empty()
            && (item_album_key == target_album
                || item_album_key.contains(&target_album)
                || target_album.contains(&item_album_key));

        let item_title_words = norm_words(&clean_title(item_title_raw, item_artist_raw));
        let item_artist_words = norm_words(&clean_artist(item_artist_raw));
        let t_hits = title_words
            .iter()
            .filter(|w| item_title_words.contains(*w))
            .count() as i32;
        let a_hits = artist_words
            .iter()
            .filter(|w| item_artist_words.contains(*w))
            .count() as i32;

        if !exact_title && !album_match && t_hits == 0 {
            continue;
        }

        let mut score = t_hits * 3 + a_hits * 3;
        if exact_title {
            score += 20;
        }
        if album_match {
            score += 12;
        }
        if score > best_score {
            best_score = score;
            best_url = Some(upgrade_mzstatic_resolution(url));
        }
    }

    best_url
}

fn parse_https_mzstatic_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path_part) = rest.split_once('/')?;
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    if lower != "mzstatic.com" && !lower.ends_with(".mzstatic.com") {
        return None;
    }
    Some((host.to_string(), format!("/{path_part}")))
}

async fn fetch_itunes_artwork(
    title: &str,
    artist: &str,
    album: &str,
    cache_dir: Option<&Path>,
) -> Option<String> {
    let cleaned_t = clean_title(title, artist);
    let cleaned_a = clean_artist(artist);
    let term = match (cleaned_t.trim(), cleaned_a.trim()) {
        ("", "") => return None,
        (t, "") => t.to_string(),
        ("", a) => a.to_string(),
        (t, a) => format!("{t} {a}"),
    };

    let search_url = format!(
        "https://itunes.apple.com/search?term={}&entity=song&limit=8",
        url_encode(&term)
    );
    let (status, body) = paced_provider_get(
        ProviderId::Itunes,
        &search_url,
        &[("Accept", "application/json")],
        512 * 1024,
        None,
    )
    .await
    .ok()?;
    if status != 200 {
        return None;
    }

    let artwork_url = pick_itunes_artwork_url(&body, title, artist, album)?;
    parse_https_mzstatic_url(&artwork_url)?;

    let (img_status, _, img_bytes) = http_get_bytes_capped(
        &artwork_url,
        &[("Accept", "image/*,*/*")],
        MAX_ONLINE_ARTWORK_BYTES,
        None,
    )
    .await
    .ok()?;
    if img_status != 200 {
        return None;
    }

    let (data_url, jpg_opt) =
        tokio::task::spawn_blocking(move || normalize_artwork_bytes(&img_bytes))
            .await
            .ok()
            .flatten()?;
    if let (Some(dir), Some(jpg)) = (cache_dir, jpg_opt) {
        let dir_owned = dir.to_path_buf();
        let t = title.to_string();
        let a = artist.to_string();
        let al = album.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            save_cached_artwork(&dir_owned, &t, &a, &al, &jpg);
        })
        .await;
    }
    Some(data_url)
}

async fn read_artwork(properties: &MediaProperties) -> Option<(String, Option<Vec<u8>>)> {
    const CHUNK: u32 = 65_536;
    let (reader, expected) = {
        let open = properties.Thumbnail().ok()?.OpenReadAsync().ok()?;
        let stream = open.await.ok()?;
        let _ = stream.Seek(0);
        let size = stream.Size().ok().unwrap_or(0);
        if size > MAX_ARTWORK_SIZE as u64 {
            return None;
        }
        (DataReader::CreateDataReader(&stream).ok()?, size)
    };
    let mut raw = Vec::with_capacity((expected as usize).min(262_144));
    loop {
        let remaining = if expected > 0 {
            expected.saturating_sub(raw.len() as u64).min(CHUNK as u64) as u32
        } else {
            CHUNK
        };
        if remaining == 0 {
            break;
        }
        let loaded = reader.LoadAsync(remaining).ok()?.await.ok()?;
        if loaded == 0 {
            break;
        }
        if raw.len() + loaded as usize > MAX_ARTWORK_SIZE {
            return None;
        }
        let mut chunk = vec![0u8; loaded as usize];
        reader.ReadBytes(&mut chunk).ok()?;
        raw.extend_from_slice(&chunk);
        if expected > 0 && raw.len() as u64 >= expected {
            break;
        }
    }
    if raw.is_empty() {
        return None;
    }
    tokio::task::spawn_blocking(move || normalize_artwork_bytes(&raw))
        .await
        .ok()
        .flatten()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaAction {
    PlayPause,
    Previous,
    Next,
}

#[tauri::command]
pub async fn control_media(
    state: tauri::State<'_, MediaState>,
    session_id: u64,
    action: MediaAction,
) -> Result<(), String> {
    let active = state
        .current
        .lock()
        .unwrap()
        .clone()
        .filter(|active| active.id == session_id)
        .ok_or("The current player changed")?;
    if !*state.enabled.borrow() {
        return Err("Media controls are paused".into());
    }
    let session = active.session;
    let info = session
        .GetPlaybackInfo()
        .map_err(|error| error.to_string())?;
    let controls = info.Controls().map_err(|error| error.to_string())?;
    let playing = info.PlaybackStatus().ok() == Some(PlaybackStatus::Playing);
    let operation = match action {
        MediaAction::Previous if controls.IsPreviousEnabled().unwrap_or(false) => {
            session.TrySkipPreviousAsync()
        }
        MediaAction::Next if controls.IsNextEnabled().unwrap_or(false) => {
            session.TrySkipNextAsync()
        }
        MediaAction::PlayPause if controls.IsPlayPauseToggleEnabled().unwrap_or(false) => {
            session.TryTogglePlayPauseAsync()
        }
        MediaAction::PlayPause if playing && controls.IsPauseEnabled().unwrap_or(false) => {
            session.TryPauseAsync()
        }
        MediaAction::PlayPause if !playing && controls.IsPlayEnabled().unwrap_or(false) => {
            session.TryPlayAsync()
        }
        _ => return Err("This player does not support the action".into()),
    }
    .map_err(|error| error.to_string())?;
    let accepted = tokio::time::timeout(REQUEST_TIMEOUT, operation.into_future())
        .await
        .map_err(|_| "The player did not respond")?
        .map_err(|error| error.to_string())?;
    state.wake.notify_one();
    if accepted {
        Ok(())
    } else {
        Err("The player declined the action".into())
    }
}

/// Trigger a global media transport action even when the Music panel is closed.
pub fn trigger_media_action_global(app: tauri::AppHandle, action: MediaAction) {
    tauri::async_runtime::spawn(async move {
        let existing = app
            .try_state::<MediaState>()
            .and_then(|s| s.current.lock().unwrap().clone().map(|a| a.session));
        let session = match existing {
            Some(s) => Some(s),
            None => {
                if let Ok(req) = SessionManager::RequestAsync() {
                    if let Ok(Ok(mgr)) =
                        tokio::time::timeout(REQUEST_TIMEOUT, req.into_future()).await
                    {
                        mgr.GetCurrentSession().ok()
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };
        let Some(session) = session else {
            return;
        };
        let Ok(info) = session.GetPlaybackInfo() else {
            return;
        };
        let Ok(controls) = info.Controls() else {
            return;
        };
        let playing = info.PlaybackStatus().ok() == Some(PlaybackStatus::Playing);
        let op = match action {
            MediaAction::Previous if controls.IsPreviousEnabled().unwrap_or(false) => {
                session.TrySkipPreviousAsync()
            }
            MediaAction::Next if controls.IsNextEnabled().unwrap_or(false) => {
                session.TrySkipNextAsync()
            }
            MediaAction::PlayPause if controls.IsPlayPauseToggleEnabled().unwrap_or(false) => {
                session.TryTogglePlayPauseAsync()
            }
            MediaAction::PlayPause if playing && controls.IsPauseEnabled().unwrap_or(false) => {
                session.TryPauseAsync()
            }
            MediaAction::PlayPause if !playing && controls.IsPlayEnabled().unwrap_or(false) => {
                session.TryPlayAsync()
            }
            _ => return,
        };
        if let Ok(operation) = op {
            let _ = tokio::time::timeout(REQUEST_TIMEOUT, operation.into_future()).await;
            if let Some(st) = app.try_state::<MediaState>() {
                st.wake.notify_one();
            }
        }
    });
}

#[tauri::command]
pub async fn seek_media(
    state: tauri::State<'_, MediaState>,
    session_id: u64,
    position_seconds: f64,
) -> Result<(), String> {
    if !position_seconds.is_finite() || position_seconds < 0.0 {
        return Err("Invalid seek position".into());
    }
    let active = state
        .current
        .lock()
        .unwrap()
        .clone()
        .filter(|active| active.id == session_id)
        .ok_or("The current player changed")?;
    let session = active.session;
    let info = session.GetPlaybackInfo().map_err(|e| e.to_string())?;
    let controls = info.Controls().map_err(|e| e.to_string())?;
    if !controls.IsPlaybackPositionEnabled().unwrap_or(false) {
        return Err("This player does not support seeking".into());
    }
    let start_ticks = session
        .GetTimelineProperties()
        .ok()
        .and_then(|t| t.StartTime().ok())
        .map(|s| s.Duration)
        .unwrap_or(0);
    let target_ticks = start_ticks + (position_seconds * TICKS_PER_SECOND).round() as i64;
    let op = session
        .TryChangePlaybackPositionAsync(target_ticks)
        .map_err(|e| e.to_string())?;
    let accepted = tokio::time::timeout(REQUEST_TIMEOUT, op.into_future())
        .await
        .map_err(|_| "Seek timed out")?
        .map_err(|e| e.to_string())?;
    state.wake.notify_one();
    if accepted {
        Ok(())
    } else {
        Err("The player declined to seek".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_png_and_bmp_artwork_to_jpeg_data_url() {
        for fmt in [image::ImageFormat::Png, image::ImageFormat::Bmp] {
            let mut img = image::RgbImage::new(4, 4);
            for p in img.pixels_mut() {
                *p = image::Rgb([40, 120, 220]);
            }
            let mut encoded = Vec::new();
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut std::io::Cursor::new(&mut encoded), fmt)
                .unwrap();
            let (url, jpg) = normalize_artwork_bytes(&encoded).expect("normalized image");
            assert!(url.starts_with("data:image/jpeg;base64,"));
            assert!(jpg.is_some());
        }
        assert!(normalize_artwork_bytes(b"not an image").is_none());
        assert!(normalize_artwork_bytes(b"").is_none());
    }

    #[test]
    fn picks_matching_itunes_artwork_and_upgrades_resolution() {
        let json = br#"{"results":[
            {"trackName":"Other Song","artistName":"Someone Else","collectionName":"Other Album","artworkUrl100":"https://is1-ssl.mzstatic.com/image/thumb/Music/v4/wrong/100x100bb.jpg"},
            {"trackName":"Totoong tayo","artistName":"Jin DC","collectionName":"Single","artworkUrl100":"https://is2-ssl.mzstatic.com/image/thumb/Music/v4/right/100x100bb.jpg"}
        ]}"#;
        let url = pick_itunes_artwork_url(json, "Totoong tayo", "Jin DC", "").unwrap();
        assert_eq!(
            url,
            "https://is2-ssl.mzstatic.com/image/thumb/Music/v4/right/600x600bb.jpg"
        );
        assert_eq!(
            parse_https_mzstatic_url(&url),
            Some((
                "is2-ssl.mzstatic.com".to_string(),
                "/image/thumb/Music/v4/right/600x600bb.jpg".to_string()
            ))
        );
        assert!(parse_https_mzstatic_url("http://is1-ssl.mzstatic.com/a.jpg").is_none());
        assert!(parse_https_mzstatic_url("https://evil.example.com/a.jpg").is_none());
    }

    #[test]
    fn itunes_matcher_handles_cleaned_titles_albums_and_rejects_non_mzstatic() {
        let json = br#"{"results":[
            {"trackName":"Blinding Lights","artistName":"The Weeknd","collectionName":"After Hours","artworkUrl100":"https://evil.example.com/100x100bb.jpg"},
            {"trackName":"Blinding Lights","artistName":"The Weeknd","collectionName":"After Hours","artworkUrl100":"https://is3-ssl.mzstatic.com/image/thumb/Music/v4/ah/100x100bb.jpg"}
        ]}"#;
        let url = pick_itunes_artwork_url(
            json,
            "The Weeknd - Blinding Lights (Official Music Video)",
            "The Weeknd - Topic",
            "After Hours",
        )
        .unwrap();
        assert_eq!(
            url,
            "https://is3-ssl.mzstatic.com/image/thumb/Music/v4/ah/600x600bb.jpg"
        );

        let album_only = br#"{"results":[
            {"trackName":"Different Track","artistName":"The Weeknd","collectionName":"After Hours","artworkUrl60":"https://is4-ssl.mzstatic.com/image/thumb/Music/v4/al/60x60bb.jpg"}
        ]}"#;
        let album_url =
            pick_itunes_artwork_url(album_only, "Unlisted Intro", "The Weeknd", "After Hours")
                .unwrap();
        assert_eq!(
            album_url,
            "https://is4-ssl.mzstatic.com/image/thumb/Music/v4/al/600x600bb.jpg"
        );
    }

    #[test]
    fn artwork_cache_prunes_oldest_entries_beyond_byte_limit() {
        let dir = std::env::temp_dir().join(format!(
            "peek_art_lru_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.jpg");
        let newer = dir.join("newer.jpg");
        let newest = dir.join("newest.jpg");
        fs::write(&old, vec![0xFFu8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&newer, vec![0xFFu8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&newest, vec![0xFFu8; 60]).unwrap();

        prune_artwork_cache(&dir, 120, Some(&newest));
        assert!(!old.exists(), "oldest cover should be evicted");
        assert!(newer.exists());
        assert!(newest.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
