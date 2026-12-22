use serde::Serialize;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    core::{BOOL, PWSTR},
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM},
        System::{
            ProcessStatus::{K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::*,
        },
        UI::WindowsAndMessaging::*,
    },
};

const MIN_BYTES: usize = 32 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(5);
const EXPIRY: Duration = Duration::from_secs(60);
const COOLDOWN: Duration = Duration::from_secs(900);

#[derive(Serialize)]
pub struct Candidate {
    id: String,
    name: &'static str,
    pid: u32,
    bytes: usize,
}

#[derive(Serialize)]
pub struct Outcome {
    before: usize,
    after: Option<usize>,
}

struct Sample {
    pid: u32,
    created: u64,
    name: &'static str,
    bytes: usize,
    cpu: u64,
    io: (u64, u64),
    at: Instant,
}

#[derive(Default)]
struct Session {
    offered: HashMap<String, Sample>,
    last: Option<Instant>,
    generation: u64,
}

static SESSION: std::sync::LazyLock<Mutex<Session>> = std::sync::LazyLock::new(Default::default);

fn allowed(path: &str, windows: &str, programs: &str) -> Option<&'static str> {
    let path = path.to_ascii_lowercase();
    let root = windows.to_ascii_lowercase();
    if !root.is_empty() {
        match path.strip_prefix(&root) {
            Some(r"\system32\notepad.exe" | r"\notepad.exe") => return Some("Notepad"),
            Some(r"\system32\mspaint.exe") => return Some("Paint"),
            _ => {}
        }
    }
    if programs.is_empty() {
        return None;
    }
    let suffix = path.strip_prefix(&programs.to_ascii_lowercase())?;
    match suffix {
        r"\notepad++\notepad++.exe" => Some("Notepad++"),
        r"\sumatrapdf\sumatrapdf.exe" => Some("SumatraPDF"),
        _ => {
            let package = suffix.strip_prefix(r"\windowsapps\")?;
            let (folder, exe) = package.split_once('\\')?;
            if !folder.ends_with("__8wekyb3d8bbwe") {
                return None;
            }
            match exe {
                r"notepad\notepad.exe" if folder.starts_with("microsoft.windowsnotepad_") => {
                    Some("Notepad")
                }
                "mspaint.exe" if folder.starts_with("microsoft.paint_") => Some("Paint"),
                _ => None,
            }
        }
    }
}

// Every visible top-level window of the process must be minimized.
fn minimized() -> Result<Vec<u32>, String> {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd).as_bool() {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            // EnumWindows calls us synchronously with the map below.
            let map = &mut *(data.0 as *mut HashMap<u32, bool>);
            *map.entry(pid).or_insert(true) &= IsIconic(hwnd).as_bool();
        }
        BOOL(1)
    }
    let mut map = HashMap::<u32, bool>::new();
    unsafe { EnumWindows(Some(visit), LPARAM(std::ptr::from_mut(&mut map) as isize)) }
        .map_err(|_| "Cannot check minimized windows.")?;
    Ok(map
        .into_iter()
        .filter_map(|(pid, ok)| ok.then_some(pid))
        .collect())
}

struct Process(HANDLE);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Process {
    fn open(pid: u32, trim: bool) -> Option<Self> {
        if pid <= 4 || pid == std::process::id() {
            return None;
        }
        let mut rights = PROCESS_QUERY_LIMITED_INFORMATION;
        if trim {
            rights |= PROCESS_SET_QUOTA;
        }
        unsafe { OpenProcess(rights, false, pid).ok().map(Self) }
    }

    fn bytes(&self) -> Option<usize> {
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        let size = std::mem::size_of_val(&counters) as u32;
        unsafe { K32GetProcessMemoryInfo(self.0, &mut counters, size) }
            .as_bool()
            .then_some(counters.WorkingSetSize)
    }

    fn sample(&self, pid: u32) -> Option<Sample> {
        fn ticks(t: FILETIME) -> u64 {
            ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
        }
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let mut critical = BOOL(1);
        let mut times = [FILETIME::default(); 4];
        let [created, exit, kernel, user] = &mut times;
        let mut io = IO_COUNTERS::default();
        unsafe {
            IsProcessCritical(self.0, &mut critical).ok()?;
            if critical.as_bool() {
                return None;
            }
            QueryFullProcessImageNameW(
                self.0,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )
            .ok()?;
            GetProcessTimes(self.0, created, exit, kernel, user).ok()?;
            GetProcessIoCounters(self.0, &mut io).ok()?;
        }
        let name = allowed(
            &String::from_utf16(&path[..len as usize]).ok()?,
            &std::env::var("SystemRoot").ok()?,
            &std::env::var("ProgramFiles").ok()?,
        )?;
        Some(Sample {
            pid,
            name,
            created: ticks(*created),
            bytes: self.bytes()?,
            cpu: ticks(*kernel) + ticks(*user),
            io: (io.ReadTransferCount, io.WriteTransferCount),
            at: Instant::now(),
        })
    }

    fn trim(&self, before: usize) -> Result<Outcome, String> {
        if !unsafe { K32EmptyWorkingSet(self.0) }.as_bool() {
            return Err("Windows declined the trim.".into());
        }
        Ok(Outcome {
            before,
            after: self.bytes(),
        })
    }
}

fn has_room(load: u32, available: u64) -> bool {
    load < 80 && available > 2 * 1024 * 1024 * 1024
}

fn check_pressure() -> Result<(), String> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut mem) }.map_err(|_| "Cannot check available RAM.")?;
    if has_room(mem.dwMemoryLoad, mem.ullAvailPhys) {
        return Err("Memory healthy. No trim needed.".into());
    }
    Ok(())
}

fn ready(session: &Session) -> Result<(), String> {
    if let Some(left) = session.last.and_then(|t| COOLDOWN.checked_sub(t.elapsed())) {
        return Err(format!("Try again in {} min.", left.as_secs() / 60 + 1));
    }
    Ok(())
}

fn quiet(old: &Sample, new: &Sample) -> bool {
    let elapsed = new.at.saturating_duration_since(old.at);
    (WAIT..EXPIRY).contains(&elapsed)
        && old.pid == new.pid
        && old.created == new.created
        && old.name == new.name
        && old.io == new.io
        && new.bytes >= MIN_BYTES
        && matches!(new.cpu.checked_sub(old.cpu), Some(0..=312_500))
}

#[tauri::command]
pub async fn memory_candidates(window: tauri::WebviewWindow) -> Result<Vec<Candidate>, String> {
    if window.label() != "main" {
        return Err("Open Peek Controls.".into());
    }
    let mut session = SESSION.lock().map_err(|_| "Memory controls unavailable.")?;
    ready(&session)?;
    session.offered.clear();
    check_pressure()?;
    session.generation += 1;
    let mut list = Vec::new();
    for pid in minimized()? {
        let Some(s) = Process::open(pid, false).and_then(|p| p.sample(pid)) else {
            continue;
        };
        if s.bytes < MIN_BYTES {
            continue;
        }
        let id = format!("{}-{pid}", session.generation);
        list.push(Candidate {
            id: id.clone(),
            pid,
            name: s.name,
            bytes: s.bytes,
        });
        session.offered.insert(id, s);
    }
    list.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    Ok(list)
}

#[tauri::command]
pub async fn optimize_memory(window: tauri::WebviewWindow, id: String) -> Result<Outcome, String> {
    if window.label() != "main" || !window.is_focused().unwrap_or(false) {
        return Err("Keep Peek focused and scan again.".into());
    }
    let mut session = SESSION.lock().map_err(|_| "Memory controls unavailable.")?;
    ready(&session)?;
    let old = session.offered.remove(&id).ok_or("Scan again.")?;
    check_pressure()?;
    let changed = "App active or unavailable. Scan again.";
    let app = Process::open(old.pid, true).ok_or(changed)?;
    let now = app.sample(old.pid).ok_or(changed)?;
    if !quiet(&old, &now) || !minimized()?.contains(&old.pid) {
        return Err(changed.into());
    }
    let mut foreground = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut foreground));
    }
    if foreground != std::process::id() {
        return Err(changed.into());
    }
    let result = app.trim(now.bytes)?;
    session.last = Some(Instant::now());
    session.offered.clear();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_healthy_memory() {
        assert!(has_room(79, 3 << 30));
        assert!(!has_room(80, 3 << 30));
        assert!(!has_room(70, 2 << 30));
    }

    #[test]
    fn rejects_unapproved_paths() {
        let check = |p| allowed(p, r"C:\Windows", r"C:\Program Files");
        assert_eq!(check(r"C:\WINDOWS\system32\notepad.exe"), Some("Notepad"));
        assert_eq!(
            check(
                r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_1.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe"
            ),
            Some("Notepad")
        );
        for p in [
            r"C:\Temp\notepad.exe",
            r"C:\Windows\explorer.exe",
            r"C:\Program Files\Chrome\chrome.exe",
            r"C:\Program Files\WindowsApps\Microsoft.Paint_1__unknown\mspaint.exe",
        ] {
            assert_eq!(check(p), None);
        }
        assert!(Process::open(std::process::id(), true).is_none());
    }

    #[test]
    fn rejects_changed_active_small_or_expired_apps() {
        let old = Sample {
            pid: 42,
            created: 123,
            name: "Paint",
            bytes: MIN_BYTES,
            cpu: 5,
            io: (0, 0),
            at: Instant::now(),
        };
        let mut new = Sample { ..old };
        assert!(!quiet(&old, &new));
        new.at += WAIT;
        assert!(quiet(&old, &new));
        assert!(!quiet(
            &old,
            &Sample {
                created: 124,
                ..new
            }
        ));
        assert!(!quiet(&old, &Sample { bytes: 1, ..new }));
        assert!(!quiet(&old, &Sample { cpu: 500000, ..new }));
        assert!(!quiet(&old, &Sample { io: (0, 1), ..new }));
        assert!(!quiet(
            &old,
            &Sample {
                at: old.at + EXPIRY,
                ..new
            }
        ));
        assert!(ready(&Session {
            last: Some(Instant::now()),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn disposable_child() {
        if std::env::var_os("PEEK_TRIM_TEST_CHILD").is_none() {
            return;
        }
        use std::io::{Read, Write};
        let bytes = std::hint::black_box(vec![77u8; 64 * 1024 * 1024]);
        println!("fixture-ready");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0]).unwrap();
        assert!(bytes.iter().all(|b| *b == 77));
    }

    #[test]
    fn trim_only_disposable_child() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            process::{Command, Stdio},
        };
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "memory::tests::disposable_child", "--nocapture"])
            .env("PEEK_TRIM_TEST_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert!(out
            .by_ref()
            .lines()
            .any(|line| line.unwrap().contains("fixture-ready")));
        let p = Process::open(child.id(), true).unwrap();
        let before = p.bytes().unwrap();
        assert!(before >= MIN_BYTES);
        let result = p.trim(before).unwrap();
        eprintln!("Working set {} -> {:?} bytes", result.before, result.after);
        child.stdin.take().unwrap().write_all(b"x").unwrap();
        assert!(child.wait().unwrap().success());
        drop(out);
    }
}
