use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::State;

use crate::preferences::PreferencesState;

const CACHE_FILE: &str = "lyrics_cache.json";
const AMLL_INDEX_FILE: &str = "amll_index.jsonl";
const AMLL_MAX_AGE_SECS: u64 = 7 * 24 * 3600;
const LRCLIB_MAX_BYTES: usize = 512 * 1024;
const AMLL_INDEX_MAX_BYTES: usize = 20 * 1024 * 1024;
const AMLL_TTML_MAX_BYTES: usize = 2 * 1024 * 1024;
const NETEASE_MAX_BYTES: usize = 512 * 1024;
const INSTRUMENTAL_SENTINEL: &str = "__PEEK_INSTRUMENTAL__";
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static SHARED_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static PROVIDER_COOLDOWNS: OnceLock<Mutex<HashMap<ProviderId, ProviderRateState>>> =
    OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ProviderId {
    LrcLib,
    Amll,
    NetEase,
    Itunes,
}

pub(crate) fn shared_http_client() -> &'static reqwest::Client {
    SHARED_HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .read_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(4)
            .user_agent(concat!(
                "Peek/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/MellowLaw/Peek)"
            ))
            .build()
            .expect("failed to build shared reqwest client")
    })
}

fn provider_cooldowns() -> &'static Mutex<HashMap<ProviderId, ProviderRateState>> {
    PROVIDER_COOLDOWNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    raw.parse::<u64>().ok().map(|s| s.clamp(1, 300))
}

pub(crate) async fn http_get_bytes_capped(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: usize,
    timeout_override: Option<Duration>,
) -> Result<(u16, Option<u64>, Vec<u8>), String> {
    let mut req = shared_http_client().get(url);
    if let Some(t) = timeout_override {
        req = req.timeout(t);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("HTTP send failed: {e}"))?;
    let status = resp.status().as_u16();
    let retry_after = if status == 429 || status == 503 {
        parse_retry_after(resp.headers())
    } else {
        None
    };

    if let Some(cl) = resp.content_length() {
        if cl as usize > max_bytes {
            return Err("HTTPS response exceeded size cap".into());
        }
    }

    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("HTTP read failed: {e}"))?
    {
        if body.len() + chunk.len() > max_bytes {
            return Err("HTTPS response exceeded size cap".into());
        }
        body.extend_from_slice(&chunk);
    }

    Ok((status, retry_after, body))
}

pub(crate) async fn paced_provider_get(
    provider: ProviderId,
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: usize,
    timeout_override: Option<Duration>,
) -> Result<(u16, Vec<u8>), FetchFailure> {
    let min_gap = match provider {
        ProviderId::LrcLib | ProviderId::NetEase => Duration::from_millis(200),
        ProviderId::Itunes => Duration::from_millis(150),
        ProviderId::Amll => Duration::from_millis(50),
    };

    let sleep_dur = {
        let map = provider_cooldowns().lock().unwrap();
        if let Some(st) = map.get(&provider) {
            if let Some(retry_at) = st.retry_at {
                let now = Instant::now();
                if retry_at > now {
                    return Err(FetchFailure::RetryAfter((retry_at - now).as_secs().max(1)));
                }
            }
            st.last_end.and_then(|last| {
                let elapsed = last.elapsed();
                if elapsed < min_gap {
                    Some(min_gap - elapsed)
                } else {
                    None
                }
            })
        } else {
            None
        }
    };

    if let Some(dur) = sleep_dur {
        tokio::time::sleep(dur).await;
    }

    let res = http_get_bytes_capped(url, headers, max_bytes, timeout_override).await;
    let mut map = provider_cooldowns().lock().unwrap();
    let entry = map.entry(provider).or_default();
    entry.last_end = Some(Instant::now());

    let (status, retry_after, body) = res.map_err(|_| FetchFailure::Network)?;
    if status == 429 || status == 503 {
        let secs = retry_after
            .unwrap_or(if status == 429 { 60 } else { 15 })
            .max(1);
        entry.retry_at = Some(Instant::now() + Duration::from_secs(secs));
        entry.retry_status = status;
        return Err(FetchFailure::RetryAfter(secs));
    }
    Ok((status, body))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricWord {
    pub time_seconds: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub time_seconds: f64,
    pub text: String,
    pub words: Vec<LyricWord>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum LyricalSnapshot {
    Disabled,
    Offline,
    Loading,
    Instrumental,
    Mismatch {
        reason: String,
    },
    NoLyrics {
        reason: String,
    },
    Plain {
        lines: Vec<String>,
    },
    Synced {
        song_id: String,
        duration_seconds: f64,
        lines: Vec<LyricLine>,
        offset_ms: f64,
        position_seconds: f64,
        sampled_at_ms: f64,
        playing: bool,
        rate: f64,
    },
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LrcLibCandidate {
    #[serde(alias = "track_name")]
    track_name: String,
    #[serde(alias = "artist_name")]
    artist_name: String,
    #[serde(alias = "album_name")]
    album_name: String,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(alias = "synced_lyrics")]
    synced_lyrics: Option<String>,
    #[serde(alias = "plain_lyrics")]
    plain_lyrics: Option<String>,
}

#[derive(Clone, Debug)]
struct AmllEntry {
    title: String,
    artists: Vec<String>,
    file: String,
}

#[derive(Clone, Debug, Default)]
struct AmllIndex {
    entries: Vec<AmllEntry>,
    by_title: HashMap<String, Vec<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LookupStatus {
    Idle,
    Loading,
    Ready,
    Instrumental,
    Miss,
    Mismatch,
    Error,
}

impl Default for LookupStatus {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Default)]
struct ActiveLookup {
    recording_key: String,
    generation: u64,
    status: LookupStatus,
    raw_lyrics: Option<String>,
    error: String,
    misses: u8,
    retry_at: Option<Instant>,
    enriched_started: bool,
}

#[derive(Default)]
struct ProviderRateState {
    last_end: Option<Instant>,
    retry_at: Option<Instant>,
    retry_status: u16,
}

#[derive(Debug)]
pub(crate) enum FetchFailure {
    RecordingMismatch(String),
    RetryAfter(u64),
    Network,
}

enum FetchOutcome {
    Lyrics(String),
    Instrumental,
    Miss,
}

pub struct LyricalState {
    config_dir: Option<PathBuf>,
    cache: Mutex<HashMap<String, String>>,
    amll_index: Mutex<Option<Arc<AmllIndex>>>,
    active: Mutex<ActiveLookup>,
    enrich_semaphore: Arc<tokio::sync::Semaphore>,
}

impl LyricalState {
    pub fn load(config_dir: Option<PathBuf>) -> Arc<Self> {
        let mut cache = HashMap::new();
        if let Some(ref dir) = config_dir {
            load_cache_map(dir.join(CACHE_FILE), &mut cache);
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            let mut legacy = HashMap::new();
            load_cache_map(PathBuf::from(home).join(".lyrical_cache.json"), &mut legacy);
            for (k, v) in legacy {
                let canon = canonical_cache_key(&k);
                cache.entry(canon).or_insert(v);
            }
        }
        Arc::new(Self {
            config_dir,
            cache: Mutex::new(cache),
            amll_index: Mutex::new(None),
            active: Mutex::new(ActiveLookup::default()),
            enrich_semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
        })
    }

    fn save_cache(&self) {
        let Some(ref dir) = self.config_dir else {
            return;
        };
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        let snapshot = self.cache.lock().unwrap().clone();
        let Ok(bytes) = serde_json::to_vec(&snapshot) else {
            return;
        };
        let path = dir.join(CACHE_FILE);
        let tmp = dir.join(format!("{CACHE_FILE}.tmp"));
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn load_cache_map(path: PathBuf, out: &mut HashMap<String, String>) {
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let Ok(map) = serde_json::from_slice::<HashMap<String, serde_json::Value>>(&bytes) else {
        return;
    };
    for (k, v) in map {
        if k == "_v" {
            continue;
        }
        if let Some(s) = v.as_str() {
            if !s.trim().is_empty() {
                out.insert(k, s.to_string());
            }
        }
    }
}

fn canonical_cache_key(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix("recording-v3:") else {
        return raw.to_string();
    };
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(rest) {
        if let Ok(compact) = serde_json::to_string(&val) {
            return format!("recording-v3:{compact}");
        }
    }
    raw.to_string()
}

fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        for lc in ch.to_lowercase() {
            if lc.is_alphanumeric() {
                out.push(lc);
                last_space = false;
            } else if lc.is_whitespace() && !last_space {
                out.push(' ');
                last_space = true;
            }
        }
    }
    out.trim().to_string()
}

pub fn title_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if ch == '\'' || ch == '’' {
            continue;
        }
        for lc in ch.to_lowercase() {
            if lc.is_alphanumeric() {
                out.push(lc);
                last_space = false;
            } else if !last_space {
                out.push(' ');
                last_space = true;
            }
        }
    }
    out.trim().to_string()
}

pub fn recording_key(title: &str, artist: &str, album: &str, duration: f64) -> String {
    let len = if duration.is_finite() && duration > 0.0 {
        duration.round() as i64
    } else {
        0
    };
    let json = serde_json::to_string(&(normalize(title), normalize(artist), normalize(album), len))
        .unwrap_or_else(|_| "[]".into());
    format!("recording-v3:{json}")
}

/// Extract canonical alternate-recording tags that must match across versions so a live,
/// acoustic, sped-up, remix, or karaoke recording never cross-matches the studio version.
pub fn version_tags(text: &str) -> BTreeSet<&'static str> {
    let mut tags = BTreeSet::new();
    let norm = title_key(text);
    if norm.is_empty() {
        return tags;
    }
    let words: Vec<&str> = norm.split_whitespace().collect();
    let has_word = |w: &str| words.iter().any(|t| *t == w);
    let has_pair = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);

    if has_word("live") {
        tags.insert("live");
    }
    if has_word("acoustic") {
        tags.insert("acoustic");
    }
    if has_pair("sped", "up") || has_word("spedup") {
        tags.insert("sped up");
    }
    if has_word("slowed") {
        tags.insert("slowed");
    }
    if has_word("reverb") {
        tags.insert("reverb");
    }
    if has_word("remix") {
        tags.insert("remix");
    }
    if has_word("karaoke") {
        tags.insert("karaoke");
    }
    if has_word("instrumental") {
        tags.insert("instrumental");
    }
    if has_word("demo") {
        tags.insert("demo");
    }
    if has_word("unplugged") {
        tags.insert("unplugged");
    }
    if has_word("piano") {
        tags.insert("piano");
    }
    if has_word("cover") {
        tags.insert("cover");
    }
    if has_word("extended") {
        tags.insert("extended");
    }
    if has_word("acapella") || has_pair("a", "capella") || has_pair("a", "cappella") {
        tags.insert("acapella");
    }
    if has_word("nightcore") {
        tags.insert("nightcore");
    }
    if has_word("stripped") {
        tags.insert("stripped");
    }
    if has_word("orchestral") {
        tags.insert("orchestral");
    }
    tags
}

/// Clean trailing YouTube/VEVO channel suffixes from artist names.
pub fn clean_artist(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    loop {
        let lower = s.to_lowercase();
        let next = if lower.ends_with(" - topic") {
            s[..s.len() - " - topic".len()].trim().to_string()
        } else if lower.ends_with(" official") {
            s[..s.len() - " official".len()].trim().to_string()
        } else if lower.ends_with(" vevo") {
            s[..s.len() - " vevo".len()].trim().to_string()
        } else if lower.ends_with("vevo") && s.len() > 4 {
            let prefix = &s[..s.len() - 4];
            if prefix
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                prefix.trim().to_string()
            } else {
                break;
            }
        } else {
            break;
        };
        if next.is_empty() || next == s {
            break;
        }
        s = next;
    }
    s
}

fn is_year_token(token: &str) -> bool {
    token.len() == 4
        && token.chars().all(|c| c.is_ascii_digit())
        && (token.starts_with("19") || token.starts_with("20"))
}

fn is_non_version_noise(segment: &str) -> bool {
    if !version_tags(segment).is_empty() {
        return false;
    }
    let norm = title_key(segment);
    if norm.is_empty() {
        return false;
    }
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }

    // Featured artist tags
    if matches!(words[0], "feat" | "ft" | "featuring" | "with") {
        return true;
    }

    // Exact common non-version descriptors
    if matches!(
        norm.as_str(),
        "official music video"
            | "official lyric video"
            | "official lyrics video"
            | "official video"
            | "official audio"
            | "official visualizer"
            | "official visualiser"
            | "official hd video"
            | "official 4k video"
            | "music video"
            | "lyric video"
            | "lyrics video"
            | "lyrics"
            | "audio"
            | "visualizer"
            | "visualiser"
            | "hd"
            | "4k"
            | "hq"
            | "explicit"
            | "clean"
            | "explicit version"
            | "clean version"
            | "radio edit"
            | "single version"
            | "album version"
            | "original mix"
            | "remaster"
            | "remastered"
            | "remastered version"
            | "bonus track"
    ) {
        return true;
    }

    // Year + remaster / remastered / HD / 4K combinations
    let all_remaster_or_media = words.iter().all(|w| {
        is_year_token(w)
            || matches!(
                *w,
                "remaster"
                    | "remastered"
                    | "version"
                    | "edit"
                    | "mix"
                    | "original"
                    | "radio"
                    | "single"
                    | "album"
                    | "official"
                    | "music"
                    | "lyric"
                    | "lyrics"
                    | "video"
                    | "audio"
                    | "visualizer"
                    | "visualiser"
                    | "hd"
                    | "4k"
                    | "hq"
                    | "explicit"
                    | "clean"
                    | "mv"
            )
    });
    if all_remaster_or_media
        && words.iter().any(|w| {
            matches!(
                *w,
                "remaster"
                    | "remastered"
                    | "official"
                    | "video"
                    | "audio"
                    | "visualizer"
                    | "visualiser"
                    | "hd"
                    | "4k"
                    | "explicit"
                    | "clean"
                    | "radio"
                    | "single"
                    | "album"
                    | "original"
                    | "mv"
            )
        })
    {
        return true;
    }

    false
}

fn strip_noise_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let open = chars[i];
        if open == '(' || open == '[' {
            let close = if open == '(' { ')' } else { ']' };
            let mut j = i + 1;
            let mut depth = 1usize;
            while j < chars.len() && depth > 0 {
                if chars[j] == open {
                    depth += 1;
                } else if chars[j] == close {
                    depth -= 1;
                }
                if depth > 0 {
                    j += 1;
                }
            }
            if depth == 0 {
                let inner: String = chars[i + 1..j].iter().collect();
                if is_non_version_noise(&inner) {
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                    i = j + 1;
                    continue;
                }
                out.push(open);
                out.push_str(&inner);
                out.push(close);
                i = j + 1;
                continue;
            }
        }
        out.push(open);
        i += 1;
    }
    collapse_whitespace(&out).trim().to_string()
}

/// Clean YouTube `Artist - Title` prefixes and non-version noise while strictly preserving
/// any real alternate-recording version tags (`Live`, `Acoustic`, `Sped Up`, `Remix`, etc.).
pub fn clean_title(raw: &str, artist: &str) -> String {
    let mut s = raw.trim().to_string();
    let cleaned_artist = clean_artist(artist);

    // Strip leading "Artist - Title" when prefix matches the artist.
    if !cleaned_artist.is_empty() {
        for sep in [" - ", " – ", " — "] {
            if let Some((left, right)) = s.split_once(sep) {
                let left_clean = clean_artist(left);
                if !left_clean.is_empty()
                    && !right.trim().is_empty()
                    && artist_matches(&left_clean, &cleaned_artist)
                {
                    s = right.trim().to_string();
                    break;
                }
            }
        }
    }

    s = strip_noise_brackets(&s);

    // Strip trailing " - <non-version noise>" segments (e.g. "- Remastered 2011", "- Radio Edit").
    loop {
        let mut stripped = false;
        for sep in [" - ", " – ", " — "] {
            if let Some((head, tail)) = s.rsplit_once(sep) {
                if !head.trim().is_empty() && is_non_version_noise(tail) {
                    s = head.trim().to_string();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }

    // Strip trailing unbracketed " feat. ..." / " ft. ..." if it carries no version tags.
    let lower = s.to_lowercase();
    for marker in [" feat. ", " ft. ", " feat ", " ft ", " featuring "] {
        if let Some(pos) = lower.find(marker) {
            let head = s[..pos].trim();
            let tail = s[pos..].trim();
            if !head.is_empty() && version_tags(tail).is_empty() {
                s = head.to_string();
                break;
            }
        }
    }

    collapse_whitespace(&s).trim().to_string()
}

fn split_artists(raw: &str) -> Vec<String> {
    let mut normalized = clean_artist(raw).to_lowercase();
    for sep in [
        " featuring ",
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " with ",
        " & ",
        " x ",
        " × ",
    ] {
        normalized = normalized.replace(sep, ",");
    }
    normalized = normalized.replace([';', '×'], ",");
    normalized
        .split(',')
        .map(|part| normalize(&clean_artist(part)))
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn artist_matches(candidate: &str, expected: &str) -> bool {
    let c_norm = normalize(&clean_artist(candidate));
    let e_norm = normalize(&clean_artist(expected));
    if c_norm.is_empty() || e_norm.is_empty() {
        return c_norm.is_empty() && e_norm.is_empty();
    }
    if c_norm == e_norm {
        return true;
    }
    let left = split_artists(candidate);
    let right = split_artists(expected);
    left.iter().any(|a| right.contains(a))
}

#[cfg(test)]
pub fn recordings_match(
    expected_title: &str,
    expected_artist: &str,
    expected_duration: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_duration: f64,
) -> bool {
    if title_key(expected_title).is_empty() || title_key(expected_title) != title_key(cand_title) {
        return false;
    }
    if (!expected_artist.trim().is_empty() || !cand_artist.trim().is_empty())
        && !artist_matches(cand_artist, expected_artist)
    {
        return false;
    }
    if expected_duration > 0.0
        && cand_duration > 0.0
        && (expected_duration - cand_duration).abs() > 8.0
    {
        return false;
    }
    true
}

fn parse_timestamp_inner(inner: &str) -> Option<f64> {
    let (min_str, rest) = inner.split_once(':')?;
    let (sec_str, frac_str) = match rest.split_once('.') {
        Some((s, f)) => (s, Some(f)),
        None => (rest, None),
    };
    if min_str.is_empty() || min_str.len() > 3 || sec_str.len() != 2 {
        return None;
    }
    let min: f64 = min_str.parse().ok()?;
    let sec: f64 = sec_str.parse().ok()?;
    if sec >= 60.0 {
        return None;
    }
    let frac_secs = match frac_str {
        Some(f) if (1..=3).contains(&f.len()) => {
            let frac: f64 = f.parse().ok()?;
            frac / 10_f64.powi(f.len() as i32)
        }
        Some(_) => return None,
        None => 0.0,
    };
    Some(min * 60.0 + sec + frac_secs)
}

fn parse_word_tags(raw_text: &str) -> (String, Vec<LyricWord>) {
    let mut words = Vec::new();
    let mut plain = String::new();
    let mut rest = raw_text;
    let mut prefix = String::new();

    while let Some(start) = rest.find('<') {
        let before = &rest[..start];
        let after_lt = &rest[start + 1..];
        if let Some(end) = after_lt.find('>') {
            let tag = &after_lt[..end];
            if let Some(time_seconds) = parse_timestamp_inner(tag) {
                if words.is_empty() {
                    prefix.push_str(before);
                } else if let Some(last) = words.last_mut() {
                    let prev: &mut LyricWord = last;
                    prev.text.push_str(before);
                }
                plain.push_str(before);
                words.push(LyricWord {
                    time_seconds,
                    text: String::new(),
                });
                rest = &after_lt[end + 1..];
                continue;
            }
        }
        plain.push_str(before);
        plain.push('<');
        rest = after_lt;
    }

    plain.push_str(rest);
    if !words.is_empty() {
        if !prefix.is_empty() {
            words[0].text = format!("{prefix}{}", words[0].text);
        }
        if let Some(last) = words.last_mut() {
            last.text.push_str(rest);
        }
    }

    if words.len() < 2 {
        return (raw_text.trim().to_string(), Vec::new());
    }
    (plain.trim().to_string(), words)
}

fn is_music_marker(cleaned: &str) -> bool {
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed
        .chars()
        .all(|c| c.is_whitespace() || matches!(c, '♪' | '♫' | '♬'))
    {
        return true;
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        return true;
    }
    let stripped = trimmed
        .trim_start_matches('(')
        .trim_end_matches(')')
        .to_lowercase();
    matches!(
        stripped.as_str(),
        "instrumental"
            | "music"
            | "guitar"
            | "solo"
            | "beat"
            | "break"
            | "drop"
            | "intro"
            | "outro"
    )
}

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut cursor = line.trim();
        let mut timestamps = Vec::new();
        while cursor.starts_with('[') {
            if let Some(close) = cursor.find(']') {
                let inner = &cursor[1..close];
                if let Some(ts) = parse_timestamp_inner(inner) {
                    timestamps.push(ts);
                    cursor = cursor[close + 1..].trim_start();
                    continue;
                }
            }
            break;
        }
        if timestamps.is_empty() {
            continue;
        }
        let (cleaned, words) = parse_word_tags(cursor);
        if is_music_marker(&cleaned) {
            continue;
        }
        for ts in timestamps {
            lines.push(LyricLine {
                time_seconds: ts,
                text: cleaned.clone(),
                words: words.clone(),
            });
        }
    }
    lines.sort_by(|a, b| a.time_seconds.total_cmp(&b.time_seconds));
    lines
}

fn has_word_tags(raw: &str) -> bool {
    let mut count = 0;
    let mut rest = raw;
    while let Some(s) = rest.find('<') {
        let after = &rest[s + 1..];
        if let Some(e) = after.find('>') {
            if parse_timestamp_inner(&after[..e]).is_some() {
                count += 1;
                if count >= 2 {
                    return true;
                }
            }
            rest = &after[e + 1..];
        } else {
            break;
        }
    }
    false
}

fn synced_timestamps_valid(synced: &str, duration: f64) -> bool {
    let lines = parse_lrc(synced);
    let mut unique_ms = HashSet::new();
    let mut max_anchor = 0.0_f64;
    for l in &lines {
        unique_ms.insert((l.time_seconds * 1000.0).round() as i64);
        if l.time_seconds > max_anchor {
            max_anchor = l.time_seconds;
        }
    }
    unique_ms.len() >= 3 && (duration <= 0.0 || max_anchor <= duration + 2.0)
}

fn duration_fallback(
    cand: &LrcLibCandidate,
    artist: &str,
    album: &str,
    duration: f64,
    difference: Option<f64>,
) -> bool {
    let Some(diff) = difference else {
        return false;
    };
    let tol = (8.0_f64).min((3.0_f64).max(duration * 0.04));
    if diff > tol {
        return false;
    }
    if normalize(&cand.artist_name) != normalize(artist) {
        return false;
    }
    if album.trim().is_empty() || title_key(&cand.album_name) != title_key(album) {
        return false;
    }
    let Some(synced) = cand.synced_lyrics.as_deref() else {
        return false;
    };
    synced_timestamps_valid(synced, duration)
}

fn best_lrclib_result_with_mode<'a>(
    candidates: &'a [LrcLibCandidate],
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
    relaxed: bool,
) -> Option<&'a LrcLibCandidate> {
    let expected_title = if relaxed {
        title_key(&clean_title(title, artist))
    } else {
        title_key(title)
    };
    if expected_title.is_empty() {
        return None;
    }
    let expected_artist = normalize(&clean_artist(artist));
    let expected_album = normalize(album);
    let expected_tags = version_tags(title);
    let mut best: Option<(
        (bool, bool, bool, bool, bool, bool, i64),
        &'a LrcLibCandidate,
    )> = None;

    for cand in candidates {
        let has_synced = cand
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = cand
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let is_inst = cand.instrumental && !has_synced && !has_plain;
        if !has_synced && !has_plain && !is_inst {
            continue;
        }

        let cand_title_key = if relaxed {
            title_key(&clean_title(&cand.track_name, &cand.artist_name))
        } else {
            title_key(&cand.track_name)
        };
        if cand_title_key != expected_title {
            continue;
        }

        if relaxed && version_tags(&cand.track_name) != expected_tags {
            continue;
        }

        if (!expected_artist.is_empty() || !cand.artist_name.trim().is_empty())
            && !artist_matches(&cand.artist_name, artist)
        {
            continue;
        }

        let length = cand.duration.unwrap_or(0.0);
        if !length.is_finite() {
            continue;
        }
        let difference = if duration > 0.0 && length > 0.0 {
            Some((length - duration).abs())
        } else {
            None
        };

        let strict_dur = difference.is_none_or(|d| d <= 2.0);
        if !relaxed {
            if !strict_dur && !duration_fallback(cand, artist, album, duration, difference) {
                continue;
            }
        } else if !strict_dur {
            let Some(diff) = difference else {
                continue;
            };
            if has_synced {
                let synced = cand.synced_lyrics.as_deref().unwrap_or("");
                if diff > 6.0 || !synced_timestamps_valid(synced, duration) {
                    continue;
                }
            } else if is_inst {
                if diff > 6.0 {
                    continue;
                }
            } else if diff > 5.0 {
                continue;
            }
        }

        let score = (
            strict_dur,
            has_synced,
            has_plain || has_synced, // prefer lyrics over instrumental if both exist
            !expected_artist.is_empty()
                && normalize(&clean_artist(&cand.artist_name)) == expected_artist,
            !expected_album.is_empty() && normalize(&cand.album_name) == expected_album,
            difference.is_some(),
            -((difference.unwrap_or(0.0) * 1000.0).round() as i64),
        );
        if best.as_ref().is_none_or(|(b_score, _)| score > *b_score) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, c)| c)
}

fn best_lrclib_result<'a>(
    candidates: &'a [LrcLibCandidate],
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
) -> Option<&'a LrcLibCandidate> {
    best_lrclib_result_with_mode(candidates, title, artist, album, duration, false)
}

fn compatible_word_lyrics(enhanced: &str, baseline: &str) -> bool {
    let collect = |raw: &str| -> HashMap<String, Vec<f64>> {
        let mut map: HashMap<String, Vec<f64>> = HashMap::new();
        for line in parse_lrc(raw) {
            let key = normalize(&line.text);
            if !key.is_empty() {
                map.entry(key).or_default().push(line.time_seconds);
            }
        }
        map
    };
    let source = collect(enhanced);
    let target = collect(baseline);
    if source.is_empty() || target.is_empty() {
        return false;
    }
    let min_len = source.len().min(target.len());
    let shared: Vec<&String> = source.keys().filter(|k| target.contains_key(*k)).collect();
    if shared.len() < 3 || (shared.len() as f64) < (min_len as f64) * 0.6 {
        return false;
    }
    for k in &shared {
        let s_times = &source[*k];
        let t_times = &target[*k];
        let s_ok = s_times
            .iter()
            .all(|a| t_times.iter().any(|b| (a - b).abs() <= 2.0));
        let t_ok = t_times
            .iter()
            .all(|a| s_times.iter().any(|b| (a - b).abs() <= 2.0));
        if !s_ok || !t_ok {
            return false;
        }
    }
    true
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3 / 2);
    for &b in input.as_bytes() {
        if matches!(
            b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~'
        ) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn parse_ttml_time(raw: &str) -> Option<f64> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if !val.contains(':') {
        let num = val.strip_suffix('s').unwrap_or(val);
        return num.parse::<f64>().ok().filter(|n| n.is_finite());
    }
    let mut total = 0.0_f64;
    for part in val.split(':') {
        let n: f64 = part.parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        total = total * 60.0 + n;
    }
    Some(total)
}

fn fmt_lrc_time(seconds: f64) -> String {
    let clamped = seconds.max(0.0);
    let mins = (clamped / 60.0).floor() as u64;
    let secs = clamped - (mins as f64) * 60.0;
    format!("{mins:02}:{secs:06.3}")
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

fn extract_xml_attr(attrs: &str, target_local: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if name_start == i {
            i += 1;
            continue;
        }
        let name = &attrs[name_start..i];
        let local = name.rsplit(':').next().unwrap_or(name);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            if local.eq_ignore_ascii_case(target_local) {
                return Some(decode_xml_entities(val));
            }
        }
    }
    None
}

fn xml_local_tag(raw_tag: &str) -> &str {
    let trimmed = raw_tag.trim_start_matches('/').trim();
    let end = trimmed
        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .unwrap_or(trimmed.len());
    let full = &trimmed[..end];
    full.rsplit(':').next().unwrap_or(full)
}

fn strip_tags_text(fragment: &str) -> String {
    let mut out = String::new();
    let mut rest = fragment;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        if let Some(gt) = rest[lt + 1..].find('>') {
            rest = &rest[lt + 1 + gt + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    decode_xml_entities(&out)
}

fn find_matching_close_tag(body: &str, open_end: usize, tag_name: &str) -> Option<(usize, usize)> {
    let mut depth = 1usize;
    let mut pos = open_end;
    while let Some(rel_lt) = body[pos..].find('<') {
        let lt = pos + rel_lt;
        let Some(rel_gt) = body[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = body[lt + 1..gt].trim();
        let is_closing = inside.starts_with('/');
        let is_self = inside.ends_with('/');
        if xml_local_tag(inside).eq_ignore_ascii_case(tag_name) {
            if is_closing {
                depth -= 1;
                if depth == 0 {
                    return Some((lt, gt + 1));
                }
            } else if !is_self {
                depth += 1;
            }
        }
        pos = gt + 1;
    }
    None
}

pub fn ttml_to_enhanced_lrc(xml: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut word_synced_lines = 0usize;
    let mut cursor = 0usize;

    while let Some(rel_lt) = xml[cursor..].find('<') {
        let lt = cursor + rel_lt;
        let Some(rel_gt) = xml[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let tag_inner = xml[lt + 1..gt].trim();
        if tag_inner.starts_with('?')
            || tag_inner.starts_with('!')
            || tag_inner.starts_with('/')
            || xml_local_tag(tag_inner) != "p"
        {
            cursor = gt + 1;
            continue;
        }
        let self_closing = tag_inner.ends_with('/');
        let attrs = tag_inner
            .trim_start_matches(|c: char| !c.is_ascii_whitespace())
            .trim_end_matches('/');
        let begin = extract_xml_attr(attrs, "begin").and_then(|s| parse_ttml_time(&s));
        let p_end = extract_xml_attr(attrs, "end").and_then(|s| parse_ttml_time(&s));

        if self_closing {
            cursor = gt + 1;
            continue;
        }
        let Some((close_start, close_after)) = find_matching_close_tag(xml, gt + 1, "p") else {
            break;
        };
        cursor = close_after;
        let Some(line_begin) = begin else {
            continue;
        };
        let p_body = &xml[gt + 1..close_start];

        let mut words: Vec<(f64, Option<f64>, String)> = Vec::new();
        let mut fallback_plain = String::new();
        let mut inner_pos = 0usize;
        while let Some(s_rel) = p_body[inner_pos..].find('<') {
            let s_lt = inner_pos + s_rel;
            let Some(s_rel_gt) = p_body[s_lt + 1..].find('>') else {
                break;
            };
            let s_gt = s_lt + 1 + s_rel_gt;
            let s_inner = p_body[s_lt + 1..s_gt].trim();
            if s_inner.starts_with('/') || xml_local_tag(s_inner) != "span" {
                inner_pos = s_gt + 1;
                continue;
            }
            let span_attrs = s_inner
                .trim_start_matches(|c: char| !c.is_ascii_whitespace())
                .trim_end_matches('/');
            let has_role = extract_xml_attr(span_attrs, "role").is_some_and(|r| !r.is_empty());

            let (span_text_raw, after_span) = if s_inner.ends_with('/') {
                (String::new(), s_gt + 1)
            } else if let Some((c_start, c_after)) =
                find_matching_close_tag(p_body, s_gt + 1, "span")
            {
                (strip_tags_text(&p_body[s_gt + 1..c_start]), c_after)
            } else {
                inner_pos = s_gt + 1;
                continue;
            };

            let tail_end = p_body[after_span..]
                .find('<')
                .map_or(p_body.len(), |n| after_span + n);
            let tail_raw = decode_xml_entities(&p_body[after_span..tail_end]);
            inner_pos = after_span;

            if has_role {
                continue;
            }
            let combined = collapse_whitespace(&format!("{span_text_raw}{tail_raw}"));
            fallback_plain.push_str(&combined);
            if combined.trim().is_empty() {
                continue;
            }
            if let Some(wb) =
                extract_xml_attr(span_attrs, "begin").and_then(|s| parse_ttml_time(&s))
            {
                let we = extract_xml_attr(span_attrs, "end").and_then(|s| parse_ttml_time(&s));
                words.push((wb, we, combined));
            }
        }

        if !words.is_empty() {
            let mut row = format!("[{}]", fmt_lrc_time(line_begin));
            for (wb, _, text) in &words {
                row.push_str(&format!("<{}>{text}", fmt_lrc_time(*wb)));
            }
            if let Some(tail) = p_end.or_else(|| words.last().and_then(|w| w.1)) {
                row.push_str(&format!("<{}>", fmt_lrc_time(tail)));
            }
            lines.push(row);
            word_synced_lines += 1;
        } else {
            let plain = if fallback_plain.trim().is_empty() {
                collapse_whitespace(&strip_tags_text(p_body))
            } else {
                fallback_plain
            };
            let trimmed = plain.trim();
            if !trimmed.is_empty() {
                lines.push(format!("[{}]{trimmed}", fmt_lrc_time(line_begin)));
            }
        }
    }

    if word_synced_lines < 4 {
        return None;
    }
    Some(lines.join("\n"))
}

/// Convert NetEase YRC (`[line_ms,dur_ms](word_ms,dur_ms,0)word`) to Enhanced LRC
/// (`[mm:ss.xxx]<mm:ss.xxx>word<mm:ss.xxx>`). Returns `None` if fewer than 4 word-synced lines exist.
pub fn netease_yrc_to_enhanced_lrc(yrc: &str) -> Option<String> {
    let mut out_lines = Vec::new();
    let mut word_synced_lines = 0usize;

    for raw_line in yrc.lines() {
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close_br) = line.find(']') else {
            continue;
        };
        let header = &line[1..close_br];
        let Some((line_ms_str, line_dur_str)) = header.split_once(',') else {
            continue;
        };
        let Ok(line_ms) = line_ms_str.trim().parse::<u64>() else {
            continue;
        };
        let line_dur_ms = line_dur_str.trim().parse::<u64>().unwrap_or(0);
        let mut rest = &line[close_br + 1..];

        let mut words: Vec<(f64, f64, String)> = Vec::new();
        while let Some(open_p) = rest.find('(') {
            let after_open = &rest[open_p + 1..];
            let Some(close_p) = after_open.find(')') else {
                break;
            };
            let tuple_str = &after_open[..close_p];
            let mut parts = tuple_str.split(',');
            let word_ms = parts.next().and_then(|s| s.trim().parse::<u64>().ok());
            let word_dur = parts.next().and_then(|s| s.trim().parse::<u64>().ok());
            let after_close = &after_open[close_p + 1..];
            let next_open = after_close.find('(').unwrap_or(after_close.len());
            let word_text = &after_close[..next_open];
            rest = &after_close[next_open..];

            if let (Some(wms), Some(wdur)) = (word_ms, word_dur) {
                if !word_text.is_empty() {
                    words.push((
                        wms as f64 / 1000.0,
                        (wms + wdur) as f64 / 1000.0,
                        word_text.to_string(),
                    ));
                }
            }
        }

        if words.is_empty() {
            continue;
        }
        let plain: String = words.iter().map(|(_, _, t)| t.as_str()).collect();
        if is_music_marker(&plain) {
            continue;
        }

        let line_start = line_ms as f64 / 1000.0;
        let line_end = if line_dur_ms > 0 {
            (line_ms + line_dur_ms) as f64 / 1000.0
        } else {
            words.last().map(|w| w.1).unwrap_or(line_start)
        };
        let mut row = format!("[{}]", fmt_lrc_time(line_start));
        for (wb, _, text) in &words {
            row.push_str(&format!("<{}>{text}", fmt_lrc_time(*wb)));
        }
        row.push_str(&format!("<{}>", fmt_lrc_time(line_end)));
        out_lines.push(row);
        word_synced_lines += 1;
    }

    if word_synced_lines < 4 {
        return None;
    }
    Some(out_lines.join("\n"))
}

fn is_safe_amll_filename(name: &str) -> bool {
    name.ends_with(".ttml")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_amll_index_bytes(data: &[u8]) -> AmllIndex {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RawIndexObj {
        metadata: Option<Vec<(String, Vec<String>)>>,
        raw_lyric_file: Option<String>,
    }
    let mut entries = Vec::new();
    let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
    let text = String::from_utf8_lossy(data);

    for line in text.lines() {
        let Ok(obj) = serde_json::from_str::<RawIndexObj>(line) else {
            continue;
        };
        let Some(fname) = obj.raw_lyric_file else {
            continue;
        };
        if !is_safe_amll_filename(&fname) {
            continue;
        }
        let mut title = None;
        let mut artists = Vec::new();
        if let Some(pairs) = obj.metadata {
            for (k, vals) in pairs {
                if k == "musicName" {
                    title = vals.into_iter().next();
                } else if k == "artists" {
                    artists = vals;
                }
            }
        }
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            let idx = entries.len();
            let joined_artists = artists.join(", ");
            let exact_key = title_key(&t);
            let cleaned_key = title_key(&clean_title(&t, &joined_artists));
            if !exact_key.is_empty() {
                by_title.entry(exact_key.clone()).or_default().push(idx);
            }
            if !cleaned_key.is_empty() && cleaned_key != exact_key {
                by_title.entry(cleaned_key).or_default().push(idx);
            }
            entries.push(AmllEntry {
                title: t,
                artists,
                file: fname,
            });
        }
    }
    AmllIndex { entries, by_title }
}

fn pick_amll_match(index: &AmllIndex, title: &str, artist: &str) -> Option<String> {
    let exact_key = title_key(title);
    let cleaned_key = title_key(&clean_title(title, artist));
    if exact_key.is_empty() && cleaned_key.is_empty() {
        return None;
    }
    let expected_tags = version_tags(title);
    let norm_artist = normalize(&clean_artist(artist));

    let mut candidate_indices: Vec<usize> = Vec::new();
    if let Some(list) = index.by_title.get(&exact_key) {
        candidate_indices.extend_from_slice(list);
    }
    if !cleaned_key.is_empty() && cleaned_key != exact_key {
        if let Some(list) = index.by_title.get(&cleaned_key) {
            for &idx in list {
                if !candidate_indices.contains(&idx) {
                    candidate_indices.push(idx);
                }
            }
        }
    }

    let mut best: Option<&str> = None;
    for idx in candidate_indices {
        let Some(e) = index.entries.get(idx) else {
            continue;
        };
        if version_tags(&e.title) != expected_tags {
            continue;
        }
        if !norm_artist.is_empty() && !e.artists.is_empty() {
            let matched = e.artists.iter().any(|a| artist_matches(a, artist))
                || artist_matches(&e.artists.join(", "), artist);
            if !matched {
                continue;
            }
        }
        if best.is_none_or(|b| e.file.as_str() > b) {
            best = Some(e.file.as_str());
        }
    }
    best.map(str::to_string)
}

fn is_file_fresh(path: &PathBuf) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .or_else(|_| {
            UNIX_EPOCH
                .elapsed()
                .map(|_| Duration::from_secs(AMLL_MAX_AGE_SECS + 1))
        })
        .is_ok_and(|age| age.as_secs() < AMLL_MAX_AGE_SECS)
}

async fn load_amll_index(state: &LyricalState) -> Option<Arc<AmllIndex>> {
    {
        let cached = state.amll_index.lock().unwrap();
        if let Some(ref idx) = *cached {
            return Some(idx.clone());
        }
    }

    let peek_idx_path = state.config_dir.as_ref().map(|d| d.join(AMLL_INDEX_FILE));
    let mut data: Option<Vec<u8>> = None;

    if let Some(ref p) = peek_idx_path {
        if is_file_fresh(p) {
            data = fs::read(p).ok();
        }
    }
    if data.is_none() {
        if let Ok(home) = std::env::var("USERPROFILE") {
            let legacy_idx = PathBuf::from(home).join(".lyrical_amll_index.jsonl");
            if is_file_fresh(&legacy_idx) {
                data = fs::read(legacy_idx).ok();
            }
        }
    }
    if data.is_none() {
        let url = "https://raw.githubusercontent.com/amll-dev/amll-ttml-db/main/metadata/raw-lyrics-index.jsonl";
        if let Ok((200, downloaded)) = paced_provider_get(
            ProviderId::Amll,
            url,
            &[("Accept", "text/plain")],
            AMLL_INDEX_MAX_BYTES,
            Some(Duration::from_secs(20)),
        )
        .await
        {
            if let Some(ref p) = peek_idx_path {
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(p, &downloaded);
            }
            data = Some(downloaded);
        } else if let Some(ref p) = peek_idx_path {
            data = fs::read(p).ok();
        }
    }

    let bytes = data?;
    let parsed = tokio::task::spawn_blocking(move || Arc::new(parse_amll_index_bytes(&bytes)))
        .await
        .ok()?;
    *state.amll_index.lock().unwrap() = Some(parsed.clone());
    Some(parsed)
}

async fn fetch_amll_lyrics(state: &LyricalState, title: &str, artist: &str) -> Option<String> {
    let index = load_amll_index(state).await?;
    let fname = pick_amll_match(&index, title, artist)?;
    if !is_safe_amll_filename(&fname) {
        return None;
    }
    let url =
        format!("https://raw.githubusercontent.com/amll-dev/amll-ttml-db/main/raw-lyrics/{fname}");
    let (status, ttml_bytes) = paced_provider_get(
        ProviderId::Amll,
        &url,
        &[("Accept", "application/xml, text/xml, */*")],
        AMLL_TTML_MAX_BYTES,
        None,
    )
    .await
    .ok()?;
    if status != 200 {
        return None;
    }
    let xml = String::from_utf8_lossy(&ttml_bytes);
    ttml_to_enhanced_lrc(&xml)
}

async fn lrclib_get(path_and_query: &str) -> Result<(u16, Vec<u8>), FetchFailure> {
    let url = format!("https://lrclib.net{path_and_query}");
    paced_provider_get(
        ProviderId::LrcLib,
        &url,
        &[("Accept", "application/json")],
        LRCLIB_MAX_BYTES,
        None,
    )
    .await
}

fn candidate_to_synced_or_inst(
    cand: &LrcLibCandidate,
    plain_fallback: &mut Option<String>,
) -> Option<FetchOutcome> {
    if let Some(synced) = cand
        .synced_lyrics
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return Some(FetchOutcome::Lyrics(synced.to_string()));
    }
    if cand.instrumental {
        return Some(FetchOutcome::Instrumental);
    }
    if plain_fallback.is_none() {
        *plain_fallback = cand
            .plain_lyrics
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
    }
    None
}

async fn fetch_lrclib_two_pass(
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
    plain_fallback: &mut Option<String>,
) -> Result<(Option<FetchOutcome>, Vec<LrcLibCandidate>), FetchFailure> {
    let mut candidates = Vec::new();

    // Pass 1a: /api/get
    let mut query = format!(
        "/api/get?track_name={}&artist_name={}",
        url_encode(title.trim()),
        url_encode(artist.trim())
    );
    if !album.trim().is_empty() {
        query.push_str("&album_name=");
        query.push_str(&url_encode(album.trim()));
    }
    if (1.0..=3600.0).contains(&duration) {
        query.push_str(&format!("&duration={}", duration.round() as u64));
    }

    let (st1, body1) = lrclib_get(&query).await?;
    if st1 >= 500 {
        return Err(FetchFailure::Network);
    }
    if st1 == 200 {
        if let Ok(item) = serde_json::from_slice::<LrcLibCandidate>(&body1) {
            candidates.push(item);
            if let Some(best) = best_lrclib_result(&candidates, title, artist, album, duration) {
                if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
                    return Ok((Some(out), candidates));
                }
            }
        }
    }

    // Pass 1b: structured /api/search
    let search_q = format!(
        "/api/search?track_name={}&artist_name={}",
        url_encode(title.trim()),
        url_encode(artist.trim())
    );
    if let Ok((200, body2)) = lrclib_get(&search_q).await {
        if let Ok(list) = serde_json::from_slice::<Vec<LrcLibCandidate>>(&body2) {
            candidates.extend(list);
            if let Some(best) = best_lrclib_result(&candidates, title, artist, album, duration) {
                if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
                    return Ok((Some(out), candidates));
                }
            }
        }
    }

    // Pass 1c: freetext /api/search
    let freetext = format!("{} {}", title_key(title), artist.trim());
    let free_q = format!("/api/search?q={}", url_encode(freetext.trim()));
    if let Ok((200, body3)) = lrclib_get(&free_q).await {
        if let Ok(list) = serde_json::from_slice::<Vec<LrcLibCandidate>>(&body3) {
            candidates.extend(list);
            if let Some(best) = best_lrclib_result(&candidates, title, artist, album, duration) {
                if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
                    return Ok((Some(out), candidates));
                }
            }
        }
    }

    // Pass 2a: relaxed match on already-collected candidates
    if let Some(best) =
        best_lrclib_result_with_mode(&candidates, title, artist, album, duration, true)
    {
        if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
            return Ok((Some(out), candidates));
        }
    }

    // Pass 2b: only make extra LRCLIB search calls if cleaned metadata actually differs
    let cleaned_title = clean_title(title, artist);
    let cleaned_artist = clean_artist(artist);
    if title_key(&cleaned_title) != title_key(title)
        || normalize(&cleaned_artist) != normalize(artist)
    {
        let clean_search_q = format!(
            "/api/search?track_name={}&artist_name={}",
            url_encode(cleaned_title.trim()),
            url_encode(cleaned_artist.trim())
        );
        if let Ok((200, body4)) = lrclib_get(&clean_search_q).await {
            if let Ok(list) = serde_json::from_slice::<Vec<LrcLibCandidate>>(&body4) {
                candidates.extend(list);
                if let Some(best) =
                    best_lrclib_result_with_mode(&candidates, title, artist, album, duration, true)
                {
                    if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
                        return Ok((Some(out), candidates));
                    }
                }
            }
        }

        let clean_free = format!("{} {}", title_key(&cleaned_title), cleaned_artist.trim());
        let clean_free_q = format!("/api/search?q={}", url_encode(clean_free.trim()));
        if let Ok((200, body5)) = lrclib_get(&clean_free_q).await {
            if let Ok(list) = serde_json::from_slice::<Vec<LrcLibCandidate>>(&body5) {
                candidates.extend(list);
                if let Some(best) =
                    best_lrclib_result_with_mode(&candidates, title, artist, album, duration, true)
                {
                    if let Some(out) = candidate_to_synced_or_inst(best, plain_fallback) {
                        return Ok((Some(out), candidates));
                    }
                }
            }
        }
    }

    Ok((None, candidates))
}

#[derive(Deserialize)]
struct NetEaseSearchResp {
    result: Option<NetEaseSearchResult>,
}

#[derive(Deserialize)]
struct NetEaseSearchResult {
    songs: Option<Vec<NetEaseSong>>,
}

#[derive(Deserialize)]
struct NetEaseSong {
    id: u64,
    name: String,
    #[serde(default)]
    artists: Vec<NetEaseArtist>,
    album: Option<NetEaseAlbum>,
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct NetEaseArtist {
    name: String,
}

#[derive(Deserialize)]
struct NetEaseAlbum {
    name: String,
}

#[derive(Deserialize)]
struct NetEaseLyricResp {
    #[serde(default)]
    nolyric: bool,
    yrc: Option<NetEaseLyricBlock>,
    lrc: Option<NetEaseLyricBlock>,
}

#[derive(Deserialize)]
struct NetEaseLyricBlock {
    lyric: Option<String>,
}

fn pick_netease_song_id(
    songs: &[NetEaseSong],
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
) -> Option<u64> {
    let candidates: Vec<LrcLibCandidate> = songs
        .iter()
        .map(|s| LrcLibCandidate {
            track_name: s.name.clone(),
            artist_name: s
                .artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            album_name: s.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            duration: s.duration.map(|ms| ms / 1000.0),
            instrumental: false,
            synced_lyrics: None,
            plain_lyrics: Some("placeholder".into()),
        })
        .collect();

    let matched = best_lrclib_result_with_mode(&candidates, title, artist, album, duration, false)
        .or_else(|| {
            best_lrclib_result_with_mode(&candidates, title, artist, album, duration, true)
        })?;
    let idx = candidates.iter().position(|c| std::ptr::eq(c, matched))?;
    songs.get(idx).map(|s| s.id)
}

async fn fetch_netease_lyrics(
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
    yrc_only: bool,
) -> Option<FetchOutcome> {
    let cleaned_title = clean_title(title, artist);
    let cleaned_artist = clean_artist(artist);
    let q = if cleaned_artist.is_empty() {
        cleaned_title
    } else {
        format!("{cleaned_title} {cleaned_artist}")
    };
    if q.trim().is_empty() {
        return None;
    }

    let headers = [
        ("User-Agent", BROWSER_USER_AGENT),
        ("Referer", "https://music.163.com/"),
        ("Accept", "application/json"),
    ];
    let search_url = format!(
        "https://music.163.com/api/search/get/web?s={}&type=1&limit=10",
        url_encode(q.trim())
    );
    let (st, body) = paced_provider_get(
        ProviderId::NetEase,
        &search_url,
        &headers,
        NETEASE_MAX_BYTES,
        None,
    )
    .await
    .ok()?;
    if st != 200 {
        return None;
    }
    let parsed: NetEaseSearchResp = serde_json::from_slice(&body).ok()?;
    let songs = parsed.result?.songs?;
    let song_id = pick_netease_song_id(&songs, title, artist, album, duration)?;

    let lyric_url =
        format!("https://music.163.com/api/song/lyric?id={song_id}&lv=1&kv=1&tv=1&yv=1");
    let (lst, lbody) = paced_provider_get(
        ProviderId::NetEase,
        &lyric_url,
        &headers,
        NETEASE_MAX_BYTES,
        None,
    )
    .await
    .ok()?;
    if lst != 200 {
        return None;
    }
    let lresp: NetEaseLyricResp = serde_json::from_slice(&lbody).ok()?;
    if lresp.nolyric {
        return Some(FetchOutcome::Instrumental);
    }
    if let Some(yrc_raw) = lresp.yrc.and_then(|b| b.lyric) {
        if let Some(enhanced) = netease_yrc_to_enhanced_lrc(&yrc_raw) {
            return Some(FetchOutcome::Lyrics(enhanced));
        }
    }
    if yrc_only {
        return None;
    }
    if let Some(lrc_raw) = lresp.lrc.and_then(|b| b.lyric) {
        if !parse_lrc(&lrc_raw).is_empty() {
            return Some(FetchOutcome::Lyrics(lrc_raw));
        }
    }
    None
}

async fn fetch_lyrics_chain(
    state: &LyricalState,
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
) -> Result<FetchOutcome, FetchFailure> {
    let mut plain_fallback: Option<String> = None;

    // Steps 2 & 3: LRCLIB Pass 1 (strict) -> Pass 2 (relaxed + cleaned search if changed)
    let lrclib_candidates =
        match fetch_lrclib_two_pass(title, artist, album, duration, &mut plain_fallback).await {
            Ok((Some(outcome), _)) => return Ok(outcome),
            Ok((None, cands)) => cands,
            Err(FetchFailure::RetryAfter(secs)) => {
                // Still try AMLL and NetEase before surfacing LRCLIB cooldown!
                if let Some(amll) = fetch_amll_lyrics(state, title, artist).await {
                    return Ok(FetchOutcome::Lyrics(amll));
                }
                if let Some(ne) = fetch_netease_lyrics(title, artist, album, duration, false).await
                {
                    return Ok(ne);
                }
                return Err(FetchFailure::RetryAfter(secs));
            }
            Err(FetchFailure::Network) => {
                // Try AMLL and NetEase if LRCLIB had a transient network error.
                if let Some(amll) = fetch_amll_lyrics(state, title, artist).await {
                    return Ok(FetchOutcome::Lyrics(amll));
                }
                if let Some(ne) = fetch_netease_lyrics(title, artist, album, duration, false).await
                {
                    return Ok(ne);
                }
                return Err(FetchFailure::Network);
            }
            Err(e) => return Err(e),
        };

    // Step 4: AMLL TTML DB fallback
    if let Some(amll) = fetch_amll_lyrics(state, title, artist).await {
        return Ok(FetchOutcome::Lyrics(amll));
    }

    // Step 5: NetEase Cloud Music fallback (YRC word-synced -> LRC line-synced)
    if let Some(ne) = fetch_netease_lyrics(title, artist, album, duration, false).await {
        return Ok(ne);
    }

    // Step 6: Plain lyrics fallback
    if let Some(plain) = plain_fallback {
        return Ok(FetchOutcome::Lyrics(plain));
    }

    if best_lrclib_result_with_mode(&lrclib_candidates, title, artist, album, 0.0, true).is_some() {
        return Err(FetchFailure::RecordingMismatch(
            "Lyrics length differs from playing track".into(),
        ));
    }

    Ok(FetchOutcome::Miss)
}

fn spawn_word_enrichment(
    state: Arc<LyricalState>,
    key: String,
    generation: u64,
    title: String,
    artist: String,
    album: String,
    duration: f64,
    baseline: String,
) {
    tauri::async_runtime::spawn(async move {
        let Ok(_permit) = state.enrich_semaphore.clone().acquire_owned().await else {
            return;
        };
        if state.active.lock().unwrap().generation != generation {
            return;
        }

        // Try AMLL TTML first, then NetEase YRC as secondary word-timing upgrade.
        let candidate = match fetch_amll_lyrics(&state, &title, &artist).await {
            Some(enhanced) if compatible_word_lyrics(&enhanced, &baseline) => Some(enhanced),
            _ => match fetch_netease_lyrics(&title, &artist, &album, duration, true).await {
                Some(FetchOutcome::Lyrics(yrc)) if compatible_word_lyrics(&yrc, &baseline) => {
                    Some(yrc)
                }
                _ => None,
            },
        };

        let Some(enhanced) = candidate else {
            return;
        };

        let mut should_save = false;
        {
            let mut active = state.active.lock().unwrap();
            if active.generation == generation && active.recording_key == key {
                active.raw_lyrics = Some(enhanced.clone());
                active.status = LookupStatus::Ready;
                should_save = true;
            }
        }
        if should_save {
            state.cache.lock().unwrap().insert(key, enhanced);
            state.save_cache();
        }
    });
}

fn snapshot_from_raw(raw: &str, song_id: String, duration_seconds: f64) -> LyricalSnapshot {
    if raw == INSTRUMENTAL_SENTINEL {
        return LyricalSnapshot::Instrumental;
    }
    let synced = parse_lrc(raw);
    if !synced.is_empty() {
        return LyricalSnapshot::Synced {
            song_id,
            duration_seconds: duration_seconds.max(0.0),
            lines: synced,
            offset_ms: 0.0,
            position_seconds: 0.0,
            sampled_at_ms: 0.0,
            playing: false,
            rate: 1.0,
        };
    }
    let plain: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    if plain.is_empty() {
        LyricalSnapshot::NoLyrics {
            reason: "No lyrics available".into(),
        }
    } else {
        LyricalSnapshot::Plain { lines: plain }
    }
}

#[tauri::command]
pub async fn get_lyrical_snapshot(
    prefs: State<'_, PreferencesState>,
    lyrical_state: State<'_, Arc<LyricalState>>,
    title: String,
    artist: String,
    album: String,
    duration_seconds: f64,
) -> Result<LyricalSnapshot, String> {
    if !prefs.0.lock().unwrap().lyrics_enabled {
        return Ok(LyricalSnapshot::Disabled);
    }
    if title.trim().is_empty() {
        return Ok(LyricalSnapshot::NoLyrics {
            reason: "Waiting for song details…".into(),
        });
    }

    let state = lyrical_state.inner().clone();
    let key = recording_key(&title, &artist, &album, duration_seconds);

    let cached_hit = state.cache.lock().unwrap().get(&key).cloned();
    if let Some(cached_raw) = cached_hit {
        if cached_raw == INSTRUMENTAL_SENTINEL {
            let mut active = state.active.lock().unwrap();
            if active.recording_key != key {
                active.generation += 1;
                active.recording_key = key;
                active.status = LookupStatus::Instrumental;
                active.raw_lyrics = Some(INSTRUMENTAL_SENTINEL.into());
                active.error.clear();
                active.misses = 0;
                active.retry_at = None;
                active.enriched_started = true;
            }
            return Ok(LyricalSnapshot::Instrumental);
        }

        let mut need_enrich = false;
        let gen_val = {
            let mut active = state.active.lock().unwrap();
            if active.recording_key != key {
                active.generation += 1;
                active.recording_key = key.clone();
                active.status = LookupStatus::Ready;
                active.raw_lyrics = Some(cached_raw.clone());
                active.error.clear();
                active.misses = 0;
                active.retry_at = None;
                active.enriched_started = false;
            }
            if !active.enriched_started
                && !has_word_tags(&cached_raw)
                && !parse_lrc(&cached_raw).is_empty()
            {
                active.enriched_started = true;
                need_enrich = true;
            }
            active.generation
        };
        if need_enrich {
            spawn_word_enrichment(
                state,
                key.clone(),
                gen_val,
                title,
                artist,
                album,
                duration_seconds,
                cached_raw.clone(),
            );
        }
        return Ok(snapshot_from_raw(&cached_raw, key, duration_seconds));
    }

    enum Action {
        Return(LyricalSnapshot),
        Start(u64),
    }

    let action = {
        let mut active = state.active.lock().unwrap();
        let now = Instant::now();
        if active.recording_key != key {
            active.generation += 1;
            active.recording_key = key.clone();
            active.status = LookupStatus::Loading;
            active.raw_lyrics = None;
            active.error.clear();
            active.misses = 0;
            active.retry_at = None;
            active.enriched_started = false;
            Action::Start(active.generation)
        } else {
            match active.status {
                LookupStatus::Loading => Action::Return(LyricalSnapshot::Loading),
                LookupStatus::Instrumental => Action::Return(LyricalSnapshot::Instrumental),
                LookupStatus::Ready => {
                    if let Some(ref raw) = active.raw_lyrics {
                        Action::Return(snapshot_from_raw(raw, key.clone(), duration_seconds))
                    } else {
                        active.status = LookupStatus::Loading;
                        Action::Start(active.generation)
                    }
                }
                LookupStatus::Miss => {
                    if active.retry_at.is_some_and(|t| now >= t) && active.misses < 3 {
                        active.status = LookupStatus::Loading;
                        active.retry_at = None;
                        Action::Start(active.generation)
                    } else {
                        Action::Return(LyricalSnapshot::NoLyrics {
                            reason: if active.error.is_empty() {
                                "No lyrics found for this recording".into()
                            } else {
                                active.error.clone()
                            },
                        })
                    }
                }
                LookupStatus::Mismatch => Action::Return(LyricalSnapshot::Mismatch {
                    reason: active.error.clone(),
                }),
                LookupStatus::Error => {
                    if active.retry_at.is_some_and(|t| now >= t) {
                        active.status = LookupStatus::Loading;
                        active.retry_at = None;
                        Action::Start(active.generation)
                    } else {
                        Action::Return(LyricalSnapshot::Offline)
                    }
                }
                LookupStatus::Idle => {
                    active.status = LookupStatus::Loading;
                    Action::Start(active.generation)
                }
            }
        }
    };

    let generation = match action {
        Action::Return(snap) => return Ok(snap),
        Action::Start(g) => g,
    };

    let bg_state = state.clone();
    let bg_key = key.clone();
    let bg_title = title.clone();
    let bg_artist = artist.clone();
    let bg_album = album.clone();
    tauri::async_runtime::spawn(async move {
        let fetched = fetch_lyrics_chain(
            &bg_state,
            &bg_title,
            &bg_artist,
            &bg_album,
            duration_seconds,
        )
        .await;
        let mut enrich_payload: Option<String> = None;
        let mut save_cache = false;

        {
            let mut active = bg_state.active.lock().unwrap();
            if active.generation != generation || active.recording_key != bg_key {
                return;
            }
            match fetched {
                Ok(FetchOutcome::Lyrics(raw)) => {
                    active.status = LookupStatus::Ready;
                    active.raw_lyrics = Some(raw.clone());
                    active.error.clear();
                    active.misses = 0;
                    active.retry_at = None;
                    if !has_word_tags(&raw) && !parse_lrc(&raw).is_empty() {
                        active.enriched_started = true;
                        enrich_payload = Some(raw.clone());
                    }
                    bg_state.cache.lock().unwrap().insert(bg_key.clone(), raw);
                    save_cache = true;
                }
                Ok(FetchOutcome::Instrumental) => {
                    active.status = LookupStatus::Instrumental;
                    active.raw_lyrics = Some(INSTRUMENTAL_SENTINEL.into());
                    active.error.clear();
                    active.misses = 0;
                    active.retry_at = None;
                    active.enriched_started = true;
                    bg_state
                        .cache
                        .lock()
                        .unwrap()
                        .insert(bg_key.clone(), INSTRUMENTAL_SENTINEL.into());
                    save_cache = true;
                }
                Ok(FetchOutcome::Miss) => {
                    active.misses = active.misses.saturating_add(1);
                    active.status = LookupStatus::Miss;
                    active.raw_lyrics = None;
                    if active.misses < 3 {
                        let wait = if active.misses == 1 { 5 } else { 20 };
                        active.retry_at = Some(Instant::now() + Duration::from_secs(wait));
                        active.error = "No matching lyrics found yet. Retrying…".into();
                    } else {
                        active.retry_at = None;
                        active.error = "No lyrics found for this recording".into();
                    }
                }
                Err(FetchFailure::RecordingMismatch(msg)) => {
                    active.misses = 3;
                    active.status = LookupStatus::Mismatch;
                    active.error = msg;
                    active.retry_at = None;
                }
                Err(FetchFailure::RetryAfter(secs)) => {
                    active.status = LookupStatus::Error;
                    active.retry_at = Some(Instant::now() + Duration::from_secs(secs));
                    active.error = "Lyrics provider busy; retrying shortly…".into();
                }
                Err(FetchFailure::Network) => {
                    active.status = LookupStatus::Error;
                    active.retry_at = Some(Instant::now() + Duration::from_secs(15));
                    active.error = "Lyrics lookup offline; retrying shortly…".into();
                }
            }
        }

        if save_cache {
            bg_state.save_cache();
        }
        if let Some(baseline) = enrich_payload {
            spawn_word_enrichment(
                bg_state,
                bg_key,
                generation,
                bg_title,
                bg_artist,
                bg_album,
                duration_seconds,
                baseline,
            );
        }
    });

    Ok(LyricalSnapshot::Loading)
}

fn find_lyrical_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("Lyrical.exe"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(
            cwd.join("..")
                .join("lyrics")
                .join("dist")
                .join("Lyrical.exe"),
        );
        candidates.push(
            cwd.join("..")
                .join("..")
                .join("lyrics")
                .join("dist")
                .join("Lyrical.exe"),
        );
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        candidates.push(
            PathBuf::from(&home)
                .join("Documents")
                .join("PROJECTS")
                .join("lyrics")
                .join("dist")
                .join("Lyrical.exe"),
        );
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local_app).join("Lyrical").join("Lyrical.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[tauri::command]
pub fn open_in_lyrical() -> Result<(), String> {
    #[cfg(windows)]
    if crate::windows::focus_window_by_title("Lyrical") {
        return Ok(());
    }
    if let Some(exe) = find_lyrical_executable() {
        std::process::Command::new(&exe)
            .spawn()
            .map_err(|e| format!("Could not start Lyrical: {e}"))?;
        return Ok(());
    }
    Err("Lyrical window not found and Lyrical.exe could not be located".into())
}

#[cfg(test)]
fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let rest = &body[pos..];
        let Some(crlf) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err("Malformed chunked response".into());
        };
        let size_line = std::str::from_utf8(&rest[..crlf]).map_err(|e| e.to_string())?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(hex, 16).map_err(|_| "Invalid chunk length".to_string())?;
        pos += crlf + 2;
        if len == 0 {
            return Ok(out);
        }
        if pos + len + 2 > body.len() || out.len() + len > LRCLIB_MAX_BYTES {
            return Err("Chunked body exceeds limit".into());
        }
        out.extend_from_slice(&body[pos..pos + len]);
        pos += len + 2;
    }
    Ok(out)
}

#[cfg(test)]
fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Incomplete HTTP headers".to_string())?;
    let head = std::str::from_utf8(&raw[..sep]).map_err(|e| e.to_string())?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "Missing status line".to_string())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Invalid HTTP status".to_string())?;
    let mut is_chunked = false;
    for header in lines {
        if let Some((name, val)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }
    let body_slice = &raw[sep + 4..];
    let body = if is_chunked {
        decode_chunked(body_slice)?
    } else {
        body_slice.to_vec()
    };
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_word_enhanced_lrc() {
        let lrc = "\
[00:05.00](Instrumental)
[00:12.50]<00:12.50>Hello <00:13.00>world
[00:20.123]Second line
[00:25][01:05.00]Repeated chorus";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "Hello world");
        assert!((lines[0].time_seconds - 12.5).abs() < 1e-6);
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].text, "Hello ");
        assert_eq!(lines[1].text, "Second line");
        assert!((lines[1].time_seconds - 20.123).abs() < 1e-6);
        assert_eq!(lines[2].text, "Repeated chorus");
        assert!((lines[2].time_seconds - 25.0).abs() < 1e-6);
        assert_eq!(lines[3].text, "Repeated chorus");
        assert!((lines[3].time_seconds - 65.0).abs() < 1e-6);
    }

    #[test]
    fn cleans_title_artist_and_preserves_version_tags() {
        assert_eq!(clean_artist("The Weeknd - Topic"), "The Weeknd");
        assert_eq!(clean_artist("TaylorSwiftVEVO"), "TaylorSwift");
        assert_eq!(clean_artist("Coldplay Official"), "Coldplay");

        assert_eq!(
            clean_title(
                "The Weeknd - Blinding Lights (Official Music Video) [4K]",
                "The Weeknd - Topic"
            ),
            "Blinding Lights"
        );
        assert_eq!(
            clean_title("Starlight (2012 Remaster) (feat. Guest)", "Muse"),
            "Starlight"
        );
        assert_eq!(
            clean_title("Dreams - Remastered 2004", "Fleetwood Mac"),
            "Dreams"
        );
        // Real alternate versions MUST be preserved!
        assert_eq!(
            clean_title("Creep (Acoustic) [Official Audio]", "Radiohead"),
            "Creep (Acoustic)"
        );
        assert_eq!(
            clean_title("Kill Bill (Sped Up) (Official Visualizer)", "SZA"),
            "Kill Bill (Sped Up)"
        );
        assert_eq!(
            clean_title("Hotel California (Live)", "Eagles"),
            "Hotel California (Live)"
        );
        assert_eq!(
            clean_title("Blinding Lights (Remix) [Explicit]", "The Weeknd"),
            "Blinding Lights (Remix)"
        );

        let tags = version_tags("Song (Slowed + Reverb) [Acoustic]");
        assert!(tags.contains("slowed"));
        assert!(tags.contains("reverb"));
        assert!(tags.contains("acoustic"));
        assert!(version_tags("Song (Official Music Video)").is_empty());

        // Collaboration separators including x / ×
        assert!(artist_matches("SZA x Kendrick Lamar", "Kendrick Lamar"));
        assert!(artist_matches("SZA × Doja Cat", "Doja Cat"));
    }

    #[test]
    fn enforces_recording_identity_and_duration_tolerance() {
        assert!(recordings_match(
            "Starlight (Remastered)",
            "Muse feat. Guest",
            240.0,
            "Starlight (Remastered)",
            "Muse",
            243.0
        ));
        assert!(!recordings_match(
            "Starlight",
            "Muse",
            240.0,
            "Starlight",
            "Muse",
            265.0
        ));
        assert!(!recordings_match(
            "Starlight",
            "Muse",
            240.0,
            "Hysteria",
            "Muse",
            240.0
        ));
    }

    #[test]
    fn pass2_relaxed_matches_empty_album_within_6s_and_rejects_mismatched_versions() {
        let synced_body = "[00:10.00]Line one\n[00:25.00]Line two\n[00:45.00]Line three";
        let studio = LrcLibCandidate {
            track_name: "Blinding Lights".into(),
            artist_name: "The Weeknd".into(),
            album_name: String::new(),
            duration: Some(205.5),
            instrumental: false,
            synced_lyrics: Some(synced_body.into()),
            plain_lyrics: None,
        };
        let acoustic = LrcLibCandidate {
            track_name: "Blinding Lights (Acoustic)".into(),
            artist_name: "The Weeknd".into(),
            album_name: String::new(),
            duration: Some(200.0),
            instrumental: false,
            synced_lyrics: Some(synced_body.into()),
            plain_lyrics: None,
        };
        let too_far = LrcLibCandidate {
            track_name: "Blinding Lights".into(),
            artist_name: "The Weeknd".into(),
            album_name: String::new(),
            duration: Some(212.0),
            instrumental: false,
            synced_lyrics: Some(synced_body.into()),
            plain_lyrics: None,
        };

        // Pass 1 strict rejects +5.5s with empty album & noisy YouTube title.
        assert!(best_lrclib_result(
            &[studio.clone()],
            "The Weeknd - Blinding Lights (Official Audio)",
            "The Weeknd - Topic",
            "",
            200.0
        )
        .is_none());

        // Pass 2 relaxed matches cleaned title + empty album within ±6s (3 valid timestamps).
        let studio_list = [studio.clone()];
        let hit = best_lrclib_result_with_mode(
            &studio_list,
            "The Weeknd - Blinding Lights (Official Audio)",
            "The Weeknd - Topic",
            "",
            200.0,
            true,
        );
        assert!(hit.is_some());

        // Pass 2 rejects mismatched version tag (Acoustic vs studio).
        assert!(best_lrclib_result_with_mode(
            &[acoustic],
            "Blinding Lights",
            "The Weeknd",
            "",
            200.0,
            true,
        )
        .is_none());

        // Pass 2 rejects duration beyond ±6s.
        assert!(best_lrclib_result_with_mode(
            &[too_far],
            "Blinding Lights",
            "The Weeknd",
            "",
            200.0,
            true,
        )
        .is_none());
    }

    #[test]
    fn detects_and_caches_instrumental_without_retrying() {
        let inst = LrcLibCandidate {
            track_name: "Orion".into(),
            artist_name: "Metallica".into(),
            album_name: "Master of Puppets".into(),
            duration: Some(507.0),
            instrumental: true,
            synced_lyrics: None,
            plain_lyrics: None,
        };
        let inst_list = [inst];
        let best = best_lrclib_result(&inst_list, "Orion", "Metallica", "Master of Puppets", 507.0)
            .expect("instrumental candidate should match");
        let mut plain = None;
        let outcome = candidate_to_synced_or_inst(best, &mut plain);
        assert!(matches!(outcome, Some(FetchOutcome::Instrumental)));

        // Cached sentinel immediately produces LyricalSnapshot::Instrumental.
        let snap = snapshot_from_raw(INSTRUMENTAL_SENTINEL, "k".into(), 507.0);
        assert!(matches!(snap, LyricalSnapshot::Instrumental));
    }

    #[test]
    fn amll_o1_index_lookup_matches_exact_and_cleaned_titles() {
        let jsonl = concat!(
            r#"{"metadata":[["musicName",["Blinding Lights (Official Audio)"]],["artists",["The Weeknd"]]],"rawLyricFile":"blinding_lights.ttml"}"#,
            "\n",
            r#"{"metadata":[["musicName",["Blinding Lights (Live)"]],["artists",["The Weeknd"]]],"rawLyricFile":"blinding_lights_live.ttml"}"#,
            "\n",
            r#"{"metadata":[["musicName",["Bad Path"]],["artists",["Evil"]]],"rawLyricFile":"../escape.ttml"}"#,
            "\n"
        );
        let idx = parse_amll_index_bytes(jsonl.as_bytes());
        assert_eq!(idx.entries.len(), 2); // unsafe filename rejected
        assert_eq!(
            pick_amll_match(&idx, "Blinding Lights", "The Weeknd").as_deref(),
            Some("blinding_lights.ttml")
        );
        assert_eq!(
            pick_amll_match(&idx, "Blinding Lights (Live)", "The Weeknd").as_deref(),
            Some("blinding_lights_live.ttml")
        );
        assert!(pick_amll_match(&idx, "Blinding Lights (Acoustic)", "The Weeknd").is_none());
    }

    #[test]
    fn converts_netease_yrc_to_enhanced_lrc() {
        let yrc = "\
[10000,2000](10000,500,0)Hello (10500,1500,0)world
[13000,2000](13000,600,0)Second (13600,1400,0)line
[16000,2000](16000,500,0)Third (16500,1500,0)line
[19000,2000](19000,400,0)Fourth (19400,1600,0)line";
        let enhanced = netease_yrc_to_enhanced_lrc(yrc).expect("4 YRC lines should convert");
        let parsed = parse_lrc(&enhanced);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].text, "Hello world");
        assert!((parsed[0].time_seconds - 10.0).abs() < 1e-6);
        assert_eq!(parsed[0].words.len(), 3);
        assert_eq!(parsed[0].words[0].text, "Hello ");
        assert_eq!(parsed[0].words[1].text, "world");
        assert!((parsed[0].words[2].time_seconds - 12.0).abs() < 1e-6);

        // Fewer than 4 word-synced lines returns None.
        let short = "[10000,2000](10000,500,0)Only (10500,1500,0)one";
        assert!(netease_yrc_to_enhanced_lrc(short).is_none());
    }

    #[test]
    fn decodes_chunked_http_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"ok\":t\r\n4\r\nrue}\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, br#"{"ok":true}"#);
    }

    #[test]
    fn scores_lrclib_candidates_and_rejects_wrong_duration() {
        let wrong_dur = LrcLibCandidate {
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            album_name: "Other".into(),
            duration: Some(300.0),
            instrumental: false,
            synced_lyrics: Some("[00:10.00]Line".into()),
            plain_lyrics: None,
        };
        let plain_exact = LrcLibCandidate {
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            album_name: "Album".into(),
            duration: Some(200.0),
            instrumental: false,
            synced_lyrics: None,
            plain_lyrics: Some("Line".into()),
        };
        let synced_album = LrcLibCandidate {
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            album_name: "Album".into(),
            duration: Some(201.0),
            instrumental: false,
            synced_lyrics: Some("[00:10.00]Line".into()),
            plain_lyrics: None,
        };
        let list = vec![wrong_dur.clone(), plain_exact, synced_album];
        let best = best_lrclib_result(&list, "Song", "Artist", "Album", 200.0).unwrap();
        assert_eq!(best.duration, Some(201.0));
        assert!(best.synced_lyrics.is_some());

        let wrong_only = [wrong_dur];
        let rejected = best_lrclib_result(&wrong_only, "Song", "Artist", "Album", 200.0);
        assert!(rejected.is_none());
    }

    #[test]
    fn converts_amll_ttml_preserving_word_spaces_and_skipping_roles() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
          <p begin="00:10.000" end="00:12.000"><span begin="00:10.000" end="00:10.500">Sa</span> <span begin="00:10.600" end="00:11.800">mga</span><span ttm:role="x-translation">In the</span></p>
          <p begin="00:13.000" end="00:15.000"><span begin="00:13.000" end="00:13.600">gabi</span> <span begin="00:13.700" end="00:14.900">na</span></p>
          <p begin="00:16.000" end="00:18.000"><span begin="00:16.000" end="00:16.500">ako</span> <span begin="00:16.600" end="00:17.800">lang</span></p>
          <p begin="00:19.000" end="00:21.000"><span begin="00:19.000" end="00:19.500">mag</span> <span begin="00:19.600" end="00:20.900">isa</span></p>
        </div></body></tt>"#;
        let lrc = ttml_to_enhanced_lrc(ttml).expect("4 word-synced lines should convert");
        let parsed = parse_lrc(&lrc);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].text, "Sa mga");
        assert_eq!(parsed[0].words.len(), 3);
        assert_eq!(parsed[0].words[0].text, "Sa ");
        assert_eq!(parsed[0].words[1].text, "mga");
        assert_eq!(parsed[0].words[2].text, "");
        assert!((parsed[0].words[2].time_seconds - 12.0).abs() < 1e-6);
        assert!(!lrc.contains("In the"));
    }

    #[test]
    fn validates_compatible_word_lyrics_alignment() {
        let base = "\
[00:10.00]First line here
[00:15.00]Second line here
[00:20.00]Third line here";
        let good = "\
[00:10.50]<00:10.50>First <00:11.00>line here
[00:14.20]<00:14.20>Second <00:15.00>line here
[00:20.90]<00:20.90>Third <00:21.20>line here";
        let shifted = "\
[00:15.00]First line here
[00:20.00]Second line here
[00:25.00]Third line here";
        assert!(compatible_word_lyrics(good, base));
        assert!(!compatible_word_lyrics(shifted, base));
    }

    #[test]
    fn percent_encodes_query_values() {
        assert_eq!(
            url_encode("Hello World & You!"),
            "Hello%20World%20%26%20You%21"
        );
    }
}
