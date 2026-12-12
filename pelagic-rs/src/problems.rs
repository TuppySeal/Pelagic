//! A short record of what went wrong, kept in the profile as `problems.log`: the web engine's processes that crashed,
//! hung or were ended (out of memory, say), and errors that stopped Pelagic itself. It says when, which part, why,
//! and the site's name (never a full address), so that a crash on a computer where nobody was watching can be looked
//! into afterwards. It stays small: past [`MAX`] it moves to `problems.old.log` and a new one starts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub const FILE: &str = "problems.log";
const OLD: &str = "problems.old.log";
const MAX: u64 = 256 * 1024;

static PATH: OnceLock<PathBuf> = OnceLock::new();
/// The first line of this run's entries: the versions, written before the first problem of the run.
static HEADER: OnceLock<String> = OnceLock::new();
static HEADER_WRITTEN: AtomicBool = AtomicBool::new(false);

/// Once at start, with the profile folder: where [`note`] writes. Also records errors that stop Pelagic (panics),
/// which otherwise vanish with the window.
pub fn start(root: &Path) {
    let _ = PATH.set(root.join(FILE));
    let engine = wry::webview_version().unwrap_or_else(|_| "unknown".into());
    let _ = HEADER.set(format!("{} {} started (web engine: Microsoft Edge WebView2 {engine})", crate::APP_NAME,
                               env!("CARGO_PKG_VERSION")));
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".into());
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        note(&panic_text(std::thread::current().name(), &place, &what));
        earlier(info);
    }));
}

/// What a panic is written as.
pub fn panic_text(thread: Option<&str>, place: &str, what: &str) -> String {
    let main = thread == Some("main");
    format!("{} stopped with an error ({}{place}): {what}",
            if main { "Pelagic" } else { "A part of Pelagic" },
            if main { String::new() } else { format!("thread {}, ", thread.unwrap_or("unnamed")) })
}

/// Adds an entry (one line, with the time) to the log. Does nothing before [`start`].
pub fn note(text: &str) {
    let Some(p) = PATH.get() else { return };
    let now = crate::store::now() as u64;
    let mut entry = String::new();
    if !HEADER_WRITTEN.swap(true, Ordering::SeqCst)
        && let Some(h) = HEADER.get()
    {
        entry += &line(now, h);
    }
    entry += &line(now, text);
    append(p, &entry, MAX);
}

/// Appends to the log; a log past `max` bytes first moves to `problems.old.log` (replacing an older one).
pub fn append(p: &Path, entry: &str, max: u64) {
    if std::fs::metadata(p).is_ok_and(|m| m.len() > max) {
        let _ = std::fs::rename(p, p.with_file_name(OLD));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = f.write_all(entry.as_bytes());
    }
}

/// "2026-12-10 18:06:47 UTC  text", one line whatever the text holds.
pub fn line(secs: u64, text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    format!("{}  {}\n", utc_stamp(secs), text.trim())
}

/// Seconds since 1970 as "YYYY-MM-DD hh:mm:ss UTC".
pub fn utc_stamp(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // civil date from a day count (Howard Hinnant's days_from_civil, backwards)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rest / 3_600, rest % 3_600 / 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_in_utc() {
        assert_eq!(utc_stamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_stamp(951_868_800), "2000-03-01 00:00:00 UTC");
        assert_eq!(utc_stamp(1_709_210_096), "2024-02-29 12:34:56 UTC");
        assert_eq!(utc_stamp(1_798_761_599), "2026-12-31 23:59:59 UTC");
    }

    #[test]
    fn an_entry_is_one_line() {
        assert_eq!(line(0, "  a page\ncrashed\r\n "), "1970-01-01 00:00:00 UTC  a page crashed\n");
    }

    #[test]
    fn panics_say_where() {
        assert_eq!(panic_text(Some("main"), "src/main.rs:12", "boom"),
                   "Pelagic stopped with an error (src/main.rs:12): boom");
        assert_eq!(panic_text(None, "src/sync.rs:3", "x"),
                   "A part of Pelagic stopped with an error (thread unnamed, src/sync.rs:3): x");
    }

    #[test]
    fn a_full_log_moves_aside() {
        let dir = std::env::temp_dir().join(format!("pelagic-problems-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        append(&p, "first\n", 10);
        append(&p, "second entry\n", 10);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first\nsecond entry\n");
        append(&p, "third\n", 10); // now past 10 bytes: the log so far is kept as the old one
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "third\n");
        assert_eq!(std::fs::read_to_string(dir.join(OLD)).unwrap(), "first\nsecond entry\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
