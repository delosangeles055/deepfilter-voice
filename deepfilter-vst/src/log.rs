//! Background worker for everything slow: the log file and the noise profile
//! file. The audio thread only ever hands it jobs with a non-blocking
//! `try_send`; if the queue is full the job is dropped, never waited for.
//!
//! Log: best-effort, at %TEMP%\DeepFilterVoice.log. For the Windows audio
//! engine (audiodg.exe) that is the LOCAL SERVICE temp folder:
//! C:\Windows\ServiceProfiles\LocalService\AppData\Local\Temp
//! Only the first few hundred lines per process are written.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::thread::ThreadId;

static LINES: AtomicU32 = AtomicU32::new(0);
const MAX_LINES: u32 = 400;
const QUEUE: usize = 64;

pub enum Job {
    Log { ms: u128, tid: ThreadId, msg: String },
    /// Write the shared noise profile to disk.
    SaveProfile(&'static str),
    /// Load the noise profile from disk if no instance has one yet.
    LoadProfile,
}

static TX: OnceLock<SyncSender<Job>> = OnceLock::new();
/// A SaveProfile job is waiting. Saves read the profile when they run, so one
/// queued save already covers any later request.
static SAVE_QUEUED: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, addr: *const u16, out: *mut isize) -> i32;
}

/// Start the worker. Called from VSTPluginMain, so the audio thread never
/// creates threads; later calls do nothing.
pub fn start() {
    sender();
}

fn sender() -> &'static SyncSender<Job> {
    TX.get_or_init(|| {
        // The worker lives as long as the process, so this DLL must too: pin
        // it, or a host calling FreeLibrary would unmap the worker's code.
        // GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
        let mut h = 0isize;
        // SAFETY: plain Win32 call; the address is a function in this module.
        let pinned = unsafe { GetModuleHandleExW(0x1 | 0x4, start as *const u16, &mut h) } != 0;
        let (tx, rx) = sync_channel(QUEUE);
        if pinned {
            let _ = std::thread::Builder::new()
                .name("DeepFilterVoice io".into())
                .spawn(move || worker(rx));
        }
        // Without a worker the receiver is dropped and every send just fails.
        tx
    })
}

/// Queue a job without blocking. Returns false if it was dropped.
pub fn send(job: Job) -> bool {
    match sender().try_send(job) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
    }
}

/// Ask for the profile to be saved; coalesces with a save already queued.
pub fn request_save(why: &'static str) {
    if SAVE_QUEUED.swap(true, Ordering::AcqRel) {
        return;
    }
    if !send(Job::SaveProfile(why)) {
        SAVE_QUEUED.store(false, Ordering::Release);
    }
}

fn worker(rx: Receiver<Job>) {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let pid = std::process::id();
    let mut file = None;
    for job in rx {
        // A panic here must not kill the worker.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
            Job::Log { ms, tid, msg } => {
                if file.is_none() {
                    let path = std::env::temp_dir().join("DeepFilterVoice.log");
                    file = OpenOptions::new().create(true).append(true).open(path).ok();
                }
                if let Some(f) = file.as_mut() {
                    let _ = writeln!(f, "{ms} [{exe} pid {pid} tid {tid:?}] {msg}");
                }
            }
            Job::SaveProfile(why) => {
                SAVE_QUEUED.store(false, Ordering::Release);
                crate::vst2::save_profile_now(why);
            }
            Job::LoadProfile => crate::vst2::load_profile_now(),
        }));
    }
}

pub fn enabled() -> bool {
    LINES.load(Ordering::Relaxed) < MAX_LINES
}

pub fn log(msg: String) {
    if LINES.fetch_add(1, Ordering::Relaxed) >= MAX_LINES {
        return;
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    send(Job::Log { ms, tid: std::thread::current().id(), msg });
}

/// Formats and queues a log line. Never blocks; formatting is skipped once
/// the line limit is reached.
macro_rules! dlog {
    ($($arg:tt)*) => {
        if $crate::log::enabled() {
            $crate::log::log(format!($($arg)*))
        }
    };
}
pub(crate) use dlog;
