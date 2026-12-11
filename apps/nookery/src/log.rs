//! A small append-only log, `logs\nookery.log` in the data folder, started afresh past 1 MiB
//! with one old file kept. Lines hold messages and error codes, never paths or names.

use crate::places;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1024 * 1024;
static GATE: Mutex<()> = Mutex::new(());

/// Appends one line. Logging never fails the caller: a line that can't be written is lost.
pub fn line(message: &str) {
    // One writer at a time, so lines don't interleave and only one thread starts a new file.
    let _held = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = (|| -> std::io::Result<()> {
        let folder = places::data_dir()?.join("logs");
        let path = folder.join("nookery.log");
        fs::create_dir_all(&folder)?;
        if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
            fs::rename(&path, folder.join("nookery.log.1"))?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(file, "{} {message}", timestamp())
    })();
}

/// `message`, with ` (error <code>)` when there is a code.
pub fn with_code(message: &str, code: Option<u32>) -> String {
    match code {
        Some(code) => format!("{message} (error {code})"),
        None => message.to_owned(),
    }
}

/// The engine's and admin helper's (message, code) form.
pub fn report(message: &str, code: Option<u32>) {
    line(&with_code(message, code));
}

/// `YYYY-MM-DD HH:MM:SS.mmmZ`, in UTC.
fn timestamp() -> String {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = since.as_secs();
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60,
        since.subsec_millis()
    )
}

/// The calendar date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn days_become_calendar_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_433), (2025, 12, 11));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}
