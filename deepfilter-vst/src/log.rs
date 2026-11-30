//! Tiny best-effort log at %TEMP%\DeepFilterVoice.log. For the Windows audio
//! engine (audiodg.exe) that is the LOCAL SERVICE temp folder:
//! C:\Windows\ServiceProfiles\LocalService\AppData\Local\Temp
//! Only the first few hundred lines per process are written.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};

static LINES: AtomicU32 = AtomicU32::new(0);
const MAX_LINES: u32 = 400;

pub fn log(msg: &str) {
    if LINES.fetch_add(1, Ordering::Relaxed) >= MAX_LINES {
        return;
    }
    let path = std::env::temp_dir().join("DeepFilterVoice.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} [{exe} pid {} tid {:?}] {msg}", std::process::id(), std::thread::current().id());
    }
}

macro_rules! dlog {
    ($($arg:tt)*) => { $crate::log::log(&format!($($arg)*)) };
}
pub(crate) use dlog;
