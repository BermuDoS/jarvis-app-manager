use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const FILE_NAME: &str = "app-manager.log";
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_LINE_CHARS: usize = 420;
static LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[cfg(not(test))]
fn data_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
}

#[cfg(test)]
fn data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("jarvis-app-manager-tests-{}", std::process::id()))
}

fn log_path() -> PathBuf { data_dir().join(FILE_NAME) }

fn timestamp() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as libc::c_long;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let mut output = [0 as libc::c_char; 32];
    let ptr = unsafe { libc::localtime_r(&seconds, &mut tm) };
    if ptr.is_null() { return format!("unix:{seconds}"); }
    let format = b"%Y-%m-%d %H:%M:%S\0";
    let len = unsafe { libc::strftime(output.as_mut_ptr(), output.len(), format.as_ptr().cast(), &tm) };
    if len == 0 { return format!("unix:{seconds}"); }
    let bytes = unsafe { std::slice::from_raw_parts(output.as_ptr().cast::<u8>(), len) };
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn sanitize(input: &str, max_chars: usize) -> String {
    let input = redact_sensitive(input);
    let mut out = String::new();
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_control() || ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space && out.chars().count() < max_chars { out.push(' '); }
        pending_space = false;
        if out.chars().count() >= max_chars { break; }
        out.push(ch);
    }
    out
}

fn redact_sensitive(input: &str) -> String {
    let mut output = input.to_owned();
    for marker in ["authorization:", "token=", "password=", "api_key=", "apikey=", "secret=", "bearer "] {
        let lower = output.to_ascii_lowercase();
        if let Some(start) = lower.find(marker) {
            let value_start = start + marker.len();
            let value_end = if marker == "authorization:" {
                output[value_start..].find('\n').map(|n| value_start + n).unwrap_or(output.len())
            } else {
                output[value_start..].find(|ch: char| ch.is_whitespace() || ch == '&' || ch == ',')
                    .map(|n| value_start + n).unwrap_or(output.len())
            };
            if value_end > value_start {
                output.replace_range(value_start..value_end, "[скрыто]");
            }
        }
    }
    output
}

#[cfg(test)]
pub fn tail_lines(input: &str, count: usize) -> Vec<String> {
    let mut lines = input.lines().rev().take(count).map(str::to_owned).collect::<Vec<_>>();
    lines.reverse();
    lines
}

pub fn record(category: &str, event: &str, result: &str, detail: &str) {
    let lock = LOCK.get_or_init(|| Mutex::new(()));
    let Ok(_guard) = lock.lock() else { return; };
    let path = log_path();
    let Some(parent) = path.parent() else { return; };
    if fs::create_dir_all(parent).is_err() { return; }
    let line = format!("{} | {} | {} | {} | {}\n",
        timestamp(), sanitize(category, 32), sanitize(event, 64),
        sanitize(result, 24), sanitize(detail, MAX_LINE_CHARS));
    let current_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if current_size.saturating_add(line.len() as u64) > MAX_FILE_BYTES {
        let backup = path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&path, &backup);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

pub fn recent(count: usize) -> String {
    let mut lines = Vec::new();
    let backup = log_path().with_extension("log.1");
    if let Ok(text) = fs::read_to_string(backup) { lines.extend(text.lines().map(str::to_owned)); }
    if let Ok(text) = fs::read_to_string(log_path()) { lines.extend(text.lines().map(str::to_owned)); }
    if lines.is_empty() { return "Пока нет записей. Действия менеджера появятся здесь.".into(); }
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}

pub fn station_recent(count: usize) -> String {
    let paths = [
        Path::new("/data/opt/jarvisd/journal/jarvis.log"),
        Path::new("/tmp/jarvisd/jarvisd.log"),
    ];
    let mut lines = Vec::new();
    for path in paths {
        if let Ok(text) = fs::read_to_string(path) {
            for line in text.lines() {
                let lower = line.to_ascii_lowercase();
                let relevant = lower.contains("app-manager")
                    || lower.contains("jarvis-app-manager")
                    || (lower.contains("yam") && (lower.contains("пакет") || lower.contains("install") || lower.contains("remove") || lower.contains("registry")));
                if relevant { lines.push(sanitize(line, 260)); }
            }
        }
    }
    if lines.is_empty() { return "Подходящих записей в журнале Jarvis пока нет.".into(); }
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}

pub fn clear() -> Result<(), String> {
    let lock = LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().map_err(|_| "Не удалось заблокировать журнал")?;
    for path in [log_path(), log_path().with_extension("log.1")] {
        match fs::remove_file(path) {
            Ok(()) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(format!("Не удалось очистить журнал: {e}")),
        }
    }
    Ok(())
}

pub fn preview() -> String {
    let own = recent(6);
    let system = station_recent(4);
    format!("Последние действия менеджера:\n{own}\n\nСобытия Jarvis:\n{system}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_newlines_and_control_characters_before_logging() {
        assert_eq!(sanitize("ok\nforged\u{0007} line", 80), "ok forged line");
    }

    #[test]
    fn limits_event_length_without_splitting_utf8() {
        assert_eq!(sanitize("станция работает", 7), "станция");
    }

    #[test]
    fn removes_common_credentials_from_log_details() {
        let clean = sanitize("token=abc123 password=hunter2 Authorization: Bearer verysecret", 200);
        assert!(!clean.contains("abc123"));
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("verysecret"));
        assert!(clean.contains("[скрыто]"));
    }

    #[test]
    fn tail_lines_returns_oldest_to_newest() {
        assert_eq!(tail_lines("one\ntwo\nthree\n", 2), vec!["two", "three"]);
    }

    #[test]
    fn records_events_in_a_persistent_readable_file() {
        record("Память", "Проверка", "Готово", "USB доступен для файлов");
        let contents = recent(100);
        assert!(contents.contains("Проверка"));
        assert!(contents.contains("USB доступен для файлов"));
    }
}