//! Hand-written VST 2.4 entry point.
//!
//! Safety rules this layer follows, because real hosts are sloppy:
//! - The AEffect struct is never freed. On effClose only the plugin state is
//!   dropped and `object` is set to null; every later call sees null and does
//!   nothing (audio passes through). A second effClose is a no-op.
//! - Every callback is wrapped in catch_unwind, so a Rust panic can never unwind
//!   into the host.
//! - Models load on a background thread. Until one is ready (about 1 s) audio
//!   passes through; when switching models the old one keeps running until the
//!   new one is ready. Hosts that only open the plugin to show its settings (the
//!   Equalizer APO editor) never load a model at all.
//! - effEditGetRect always returns a valid rectangle: Equalizer APO's editor
//!   uses it without checking.
//! - The audio callback never waits: it only `try_lock`s (and passes audio
//!   through if the state is busy), and leaves file I/O and logging to the
//!   background worker in `log`.

use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;

use crate::editor;
use crate::engine::{Engine, Model, FIFO_CAPACITY, MODEL_SR};
use crate::log::{self as worker, dlog, Job};
use crate::prefilter::Profile;
use crate::{default_normalized, model_from, param_text, settings_from, N_PARAMS, P_LEARN, SPECS};

/// Learned noise profile, shared by every instance in this process. Equalizer
/// APO recreates the plugin whenever a setting changes, so the profile also
/// lives in a file (see `Profile::path`).
static PROFILE: Mutex<Option<Profile>> = Mutex::new(None);
/// Loaded models from closed instances, reused by the next instance so a
/// settings change doesn't mean another second of uncleaned audio.
static POOL: Mutex<Vec<SendEngine>> = Mutex::new(Vec::new());
const POOL_MAX: usize = 2;
/// Serializes writes of the profile file (worker and effClose may both save).
static SAVE_IO: Mutex<()> = Mutex::new(());

pub type HostCallback = extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type DispatcherFn = extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type ProcessFn = extern "C" fn(*mut AEffect, *const *const f32, *const *mut f32, i32);
type ProcessDoubleFn = extern "C" fn(*mut AEffect, *const *const f64, *const *mut f64, i32);
type SetParamFn = extern "C" fn(*mut AEffect, i32, f32);
type GetParamFn = extern "C" fn(*mut AEffect, i32) -> f32;

#[repr(C)]
pub struct AEffect {
    magic: i32,
    dispatcher: DispatcherFn,
    process: ProcessFn, // deprecated accumulating process; treated like replacing
    set_parameter: SetParamFn,
    get_parameter: GetParamFn,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    resvd1: isize,
    resvd2: isize,
    initial_delay: i32,
    real_qualities: i32,
    off_qualities: i32,
    io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: ProcessFn,
    process_double_replacing: ProcessDoubleFn,
    future: [u8; 56],
}

#[repr(C)]
pub struct ERect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

static EDITOR_RECT: ERect = ERect { top: 0, left: 0, bottom: editor::HEIGHT as i16, right: editor::WIDTH as i16 };

const MAGIC: i32 = i32::from_be_bytes(*b"VstP");
const FLAG_HAS_EDITOR: i32 = 1 << 0;
const FLAG_CAN_REPLACING: i32 = 1 << 4;
const UNIQUE_ID: i32 = i32::from_be_bytes(*b"DFn3");
/// FIFO (1 hop) + STFT overlap (1 hop) + lookahead: Quality 2 hops, Low latency 0.
fn nominal_latency(m: Model) -> i32 {
    match m {
        Model::Quality => 1920,
        Model::LowLatency => 960,
    }
}

pub struct State {
    /// Normalized host parameter values, stored as f32 bits so the host's GUI
    /// thread and the audio thread can both use them without locking.
    params: [AtomicU32; N_PARAMS],
    host: Option<HostCallback>,
    effect: *mut AEffect,
    /// Settings window, 0 when closed.
    pub editor_hwnd: AtomicIsize,
    /// Everything the audio thread touches.
    dsp: Mutex<Dsp>,
}

struct Dsp {
    engine: Option<Engine>,
    /// Model being loaded in the background, and where the result arrives.
    loading: Option<(Model, Receiver<Result<SendEngine, String>>)>,
    failed: Option<Model>,
    sample_rate: f32,
    mono_in: Vec<f32>,
    mono_out: Vec<f32>,
    logged_first_process: bool,
    /// Noise Learn was on during the previous block.
    was_learning: bool,
    samples_since_save: usize,
    profile_load_tried: bool,
}

impl Drop for Dsp {
    fn drop(&mut self) {
        if self.was_learning {
            // effClose runs on the host's control thread, so save right away.
            save_profile_now("instance closed while learning");
        }
        if let Some(e) = self.engine.take() {
            if let Ok(mut pool) = POOL.lock() {
                if pool.len() < POOL_MAX {
                    pool.push(SendEngine(e));
                }
            }
        }
    }
}

/// Write the shared profile to disk. Not for the audio thread. The profile is
/// copied first, so PROFILE is never held during file I/O.
pub(crate) fn save_profile_now(why: &str) {
    let snapshot = match PROFILE.lock() {
        Ok(p) => p.clone(),
        Err(_) => return,
    };
    let Some(p) = snapshot else { return };
    let _io = SAVE_IO.lock();
    match p.save() {
        Ok(()) => dlog!("noise profile saved ({why}): {:.1} s of noise", p.seconds()),
        Err(e) => dlog!("could not save noise profile to {}: {e}", Profile::path().display()),
    }
}

/// Load the profile from disk unless one is already in memory. Not for the
/// audio thread; PROFILE is not held while the file is read.
pub(crate) fn load_profile_now() {
    if PROFILE.lock().map(|p| p.is_some()).unwrap_or(true) {
        return;
    }
    let loaded = Profile::load();
    if let Ok(mut p) = PROFILE.lock() {
        if p.is_none() {
            match loaded.as_ref() {
                Some(pr) => dlog!("noise profile loaded: {:.1} s of noise", pr.seconds()),
                None => dlog!("no saved noise profile found"),
            }
            *p = loaded;
        }
    }
}

/// Text for the Noise Learn value: whether a profile exists and how long it is.
fn learn_status(learning: bool) -> String {
    if learning {
        return "Learning".into();
    }
    // Separate statements so the lock is released before the file is read.
    let in_memory = PROFILE.lock().ok().and_then(|p| p.as_ref().map(|p| p.seconds()));
    let secs = in_memory.or_else(|| Profile::load().map(|p| p.seconds()));
    match secs {
        Some(s) if s >= 0.5 => format!("Off ({s:.0} s)"),
        Some(_) => "Off (too short)".into(),
        None => "Off (none)".into(),
    }
}

/// The tract model inside Engine holds `Rc`s, so it isn't `Send`. An Engine is
/// built on the loader thread and then handed over whole; the loader keeps no
/// reference to it, so its `Rc`s are never shared between threads.
struct SendEngine(Engine);
unsafe impl Send for SendEngine {}
// SAFETY: Dsp is only ever reached through the Mutex in State (same argument).
unsafe impl Send for Dsp {}

impl State {
    pub fn param(&self, i: usize) -> f32 {
        f32::from_bits(self.params[i].load(Ordering::Relaxed))
    }
    fn norm(&self) -> [f32; N_PARAMS] {
        std::array::from_fn(|i| self.param(i))
    }
    /// Called by the settings window when a slider moves.
    pub fn set_param_from_gui(&self, i: usize, v: f32) {
        if i >= N_PARAMS {
            return;
        }
        self.params[i].store(v.clamp(0., 1.).to_bits(), Ordering::Relaxed);
        if let Some(host) = self.host {
            // audioMasterAutomate, so the host knows the value changed and saves it.
            host(self.effect, 0, i as i32, 0, ptr::null_mut(), v);
        }
    }
    pub fn param_display(&self, i: usize) -> String {
        if i == P_LEARN {
            return learn_status(self.param(P_LEARN) >= 0.5);
        }
        param_text(&self.norm(), i)
    }
}

impl Dsp {
    /// Make sure `want` is running or loading. Returns nothing; check `engine`.
    fn update_engine(&mut self, want: Model, effect: *mut AEffect) {
        // Pick up a finished background load.
        if let Some((m, rx)) = &self.loading {
            match rx.try_recv() {
                Ok(Ok(SendEngine(mut e))) => {
                    dlog!("{} model ready, latency {} samples", m.name(), e.latency);
                    e.reset_buffers();
                    // SAFETY: effect is the leaked AEffect this state belongs to.
                    unsafe { (*effect).initial_delay = e.latency as i32 };
                    if let Some(old) = self.engine.replace(e) {
                        if let Ok(mut pool) = POOL.try_lock() {
                            if pool.len() < POOL_MAX {
                                pool.push(SendEngine(old));
                            }
                        }
                    }
                    self.loading = None;
                }
                Ok(Err(err)) => {
                    dlog!("{} model failed to load: {err}", m.name());
                    self.failed = Some(*m);
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    dlog!("{} model loader died", m.name());
                    self.failed = Some(*m);
                    self.loading = None;
                }
            }
        }
        let have = self.engine.as_ref().map(|e| e.model);
        let busy = self.loading.as_ref().map(|(m, _)| *m);
        if have == Some(want) || busy == Some(want) || self.failed == Some(want) {
            return;
        }
        if busy.is_some() {
            return; // let the current load finish first; we'll switch after
        }
        // A model left by a closed instance (Equalizer APO recreates the plugin
        // on every settings change) can be used right away.
        // try_lock: this may run on the audio thread. If the pool is busy,
        // try again on the next block rather than wait.
        match POOL.try_lock() {
            Ok(mut pool) => {
                if let Some(i) = pool.iter().position(|e| e.0.model == want) {
                    let SendEngine(mut e) = pool.swap_remove(i);
                    e.reset_buffers();
                    dlog!("reusing loaded {} model", want.name());
                    if let Some(old) = self.engine.replace(e) {
                        pool.push(SendEngine(old));
                    }
                    return;
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => return,
            Err(std::sync::TryLockError::Poisoned(_)) => {}
        }
        dlog!("loading {} model in the background", want.name());
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("DeepFilterVoice loader".into())
            .stack_size(8 << 20)
            .spawn(move || {
                let r = catch_unwind(|| Engine::new(want))
                    .unwrap_or_else(|_| Err("panic while loading".into()))
                    .map(SendEngine);
                let _ = tx.send(r);
            });
        match spawned {
            Ok(_) => self.loading = Some((want, rx)),
            Err(e) => {
                dlog!("could not start loader thread: {e}");
                self.failed = Some(want);
            }
        }
    }
}

fn state<'a>(effect: *mut AEffect) -> Option<&'a State> {
    if effect.is_null() {
        return None;
    }
    // SAFETY: the AEffect is leaked and never freed; `object` is either null or
    // a live Box<State> (set to null before the Box is dropped).
    unsafe {
        let obj = (*effect).object;
        if obj.is_null() {
            None
        } else {
            Some(&*(obj as *const State))
        }
    }
}

unsafe fn write_str(ptr: *mut c_void, s: &str, max_len: usize) {
    if ptr.is_null() {
        return;
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(max_len.saturating_sub(1));
    ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, n);
    *(ptr as *mut u8).add(n) = 0;
}

fn opcode_name(op: i32) -> &'static str {
    match op {
        0 => "effOpen", 1 => "effClose", 2 => "effSetProgram", 3 => "effGetProgram",
        5 => "effGetProgramName", 6 => "effGetParamLabel", 7 => "effGetParamDisplay",
        8 => "effGetParamName", 10 => "effSetSampleRate", 11 => "effSetBlockSize",
        12 => "effMainsChanged", 13 => "effEditGetRect", 14 => "effEditOpen", 15 => "effEditClose",
        19 => "effEditIdle", 23 => "effGetChunk", 24 => "effSetChunk", 25 => "effProcessEvents",
        26 => "effCanBeAutomated", 35 => "effGetPlugCategory", 45 => "effGetEffectName",
        47 => "effGetVendorString", 48 => "effGetProductString", 49 => "effGetVendorVersion",
        51 => "effCanDo", 58 => "effGetVstVersion", 71 => "effStartProcess", 72 => "effStopProcess",
        _ => "?",
    }
}

extern "C" fn dispatcher(effect: *mut AEffect, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
    catch_unwind(AssertUnwindSafe(|| unsafe { dispatch(effect, op, index, value, ptr, opt) })).unwrap_or(0)
}

unsafe fn dispatch(effect: *mut AEffect, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
    // Log everything except the chatty per-parameter/idle calls.
    if !matches!(op, 6 | 7 | 8 | 13 | 19 | 26 | 53) {
        let extra = if op == 51 && !ptr.is_null() {
            CStr::from_ptr(ptr as *const c_char).to_string_lossy().into_owned()
        } else {
            String::new()
        };
        dlog!("dispatcher {op} {} index {index} value {value} opt {opt} {extra}", opcode_name(op));
    }

    if op == 1 {
        // effClose: drop the state once, keep the AEffect alive forever.
        if !effect.is_null() {
            if let Some(st) = state(effect) {
                editor::close(st);
            }
            let obj = std::mem::replace(&mut (*effect).object, ptr::null_mut());
            if !obj.is_null() {
                drop(Box::from_raw(obj as *mut State));
                dlog!("closed");
            } else {
                dlog!("effClose on already closed instance ignored");
            }
        }
        return 1;
    }

    // Calls that don't need live state.
    match op {
        13 => {
            // effEditGetRect: ptr is an ERect**. Always answer, even when closed.
            if !ptr.is_null() {
                *(ptr as *mut *const ERect) = &EDITOR_RECT;
            }
            return 1;
        }
        35 => return 1,    // effGetPlugCategory: kPlugCategEffect
        58 => return 2400, // effGetVstVersion
        49 => return 100,  // effGetVendorVersion
        45 => { write_str(ptr, "DeepFilter Voice", 32); return 1; }
        47 => { write_str(ptr, "DeepFilterNet3 VST", 64); return 1; }
        48 => { write_str(ptr, "DeepFilter Voice", 64); return 1; }
        _ => {}
    }

    let Some(st) = state(effect) else { return 0 };
    let idx = index as usize;
    match op {
        0 => 0, // effOpen
        5 => { write_str(ptr, "Default", 24); 0 } // effGetProgramName
        // Lengths: Equalizer APO works with JUCE plugins, which write up to 32
        // bytes for names and 24 for labels/display, so these limits are safe.
        6 => { if idx < N_PARAMS { write_str(ptr, SPECS[idx].label, 16); } 0 }
        7 => { if idx < N_PARAMS { write_str(ptr, &param_text(&st.norm(), idx), 16); } 0 }
        8 => { if idx < N_PARAMS { write_str(ptr, SPECS[idx].name, 24); } 0 }
        10 => {
            if let Ok(mut d) = st.dsp.lock() {
                d.sample_rate = opt;
            }
            if (opt - MODEL_SR as f32).abs() >= 1. {
                dlog!("sample rate {opt} is not 48000: plugin will pass audio through unchanged");
            }
            0
        }
        11 => 0, // effSetBlockSize: any block size works
        12 => {
            // effMainsChanged: value 1 = resume. Start loading the model now.
            if value != 0 {
                // Read the noise profile file here, not on the audio thread.
                load_profile_now();
                if let Ok(mut d) = st.dsp.lock() {
                    if (d.sample_rate - MODEL_SR as f32).abs() < 1. {
                        d.update_engine(model_from(&st.norm()), effect);
                    }
                    if let Some(e) = d.engine.as_mut() {
                        e.reset_buffers();
                    }
                }
            }
            0
        }
        14 => {
            // effEditOpen: ptr is the parent HWND.
            if editor::open(st, ptr as isize) { 1 } else { 0 }
        }
        15 => { editor::close(st); 0 }
        23 => 0, // effGetChunk: no chunks, parameters are saved individually
        26 => if idx < N_PARAMS { 1 } else { 0 }, // effCanBeAutomated
        51 => {
            // effCanDo
            if ptr.is_null() {
                return 0;
            }
            match CStr::from_ptr(ptr as *const c_char).to_bytes() {
                b"bypass" => -1,
                b"2in2out" | b"1in1out" | b"1in2out" | b"2in1out" => 1,
                _ => 0,
            }
        }
        _ => 0,
    }
}

unsafe fn run(effect: *mut AEffect, inputs: *const *const f32, outputs: *const *mut f32, frames: i32) {
    if effect.is_null() || outputs.is_null() || frames <= 0 {
        return;
    }
    let n = frames as usize;
    let n_in = if inputs.is_null() { 0 } else { (*effect).num_inputs.max(0) as usize };
    let n_out = (*effect).num_outputs.max(0) as usize;

    // Closed instance, or state busy on another thread: pass through if we
    // can, else silence. Never wait on the audio thread.
    let pass_through = || {
        for c in 0..n_out {
            let o = *outputs.add(c);
            if o.is_null() {
                continue;
            }
            let i = if n_in > 0 { *inputs.add(c.min(n_in - 1)) } else { ptr::null() };
            if i.is_null() {
                ptr::write_bytes(o, 0, n);
            } else if i != o as *const f32 {
                ptr::copy(i, o, n);
            }
        }
    };
    let Some(st) = state(effect) else { return pass_through() };
    let Ok(mut d) = st.dsp.try_lock() else { return pass_through() };
    let d = &mut *d;

    // Read all inputs first: hosts may pass the same buffers for input and output.
    d.mono_in.clear();
    d.mono_in.resize(n, 0.);
    let mut n_valid = 0;
    for c in 0..n_in {
        let i = *inputs.add(c);
        if i.is_null() {
            continue;
        }
        n_valid += 1;
        let src = std::slice::from_raw_parts(i, n);
        for (m, &x) in d.mono_in.iter_mut().zip(src) {
            *m += x;
        }
    }
    if n_valid > 1 {
        let s = 1. / n_valid as f32;
        d.mono_in.iter_mut().for_each(|m| *m *= s);
    }

    if !d.logged_first_process {
        d.logged_first_process = true;
        dlog!("first process call: {n} frames, {n_in} in / {n_out} out, sample rate {}", d.sample_rate);
    }

    let norm = st.norm();
    let settings = settings_from(&norm);

    // Noise Learn bookkeeping: switching it on starts a fresh profile,
    // switching it off (or closing while on) saves it for later instances.
    // Disk I/O is queued for the worker thread, never done here.
    if settings.noise_learn && !d.was_learning {
        // If another thread holds the profile, start on the next block.
        if let Ok(mut p) = PROFILE.try_lock() {
            match p.as_mut() {
                Some(pr) => {
                    // Reuse the existing buffer: no allocation.
                    pr.sum.iter_mut().for_each(|v| *v = 0.);
                    pr.frames = 0;
                }
                None => *p = Some(Profile::new()),
            }
            drop(p);
            dlog!("noise learning started");
            d.samples_since_save = 0;
            d.was_learning = true;
        }
    } else if !settings.noise_learn && d.was_learning {
        worker::request_save("learning switched off");
        d.was_learning = false;
    }
    if d.was_learning {
        d.samples_since_save += n;
        if d.samples_since_save >= MODEL_SR / 2 {
            d.samples_since_save = 0;
            worker::request_save("while learning");
        }
    } else if settings.noise_strength > 0. && !d.profile_load_tried {
        // Normally already loaded at resume; this covers hosts that skip it.
        d.profile_load_tried = worker::send(Job::LoadProfile);
    }

    let active = (d.sample_rate - MODEL_SR as f32).abs() < 1.;
    if active {
        d.update_engine(model_from(&norm), effect);
    }
    d.mono_out.clear();
    d.mono_out.resize(n, 0.);
    let mut cleaned = false;
    if active {
        if let Some(e) = d.engine.as_mut() {
            let lat = e.latency_for(&settings) as i32;
            if (*effect).initial_delay != lat {
                (*effect).initial_delay = lat;
            }
            let (mi, mo) = (&d.mono_in, &mut d.mono_out);
            // Busy profile: the subtractor uses its own last copy for this block.
            let mut guard = if settings.uses_subtractor() { PROFILE.try_lock().ok() } else { None };
            let profile = guard.as_mut().and_then(|g| g.as_mut());
            match catch_unwind(AssertUnwindSafe(|| e.process(mi, mo, &settings, profile))) {
                Ok(Ok(())) => cleaned = true,
                Ok(Err(err)) => dlog!("process error, switching to pass-through: {err}"),
                Err(_) => dlog!("process panicked, switching to pass-through"),
            }
            if !cleaned {
                d.failed = d.engine.take().map(|e| e.model);
            }
        }
    }
    if !cleaned {
        d.mono_out.copy_from_slice(&d.mono_in);
    }

    for c in 0..n_out {
        let o = *outputs.add(c);
        if !o.is_null() {
            ptr::copy_nonoverlapping(d.mono_out.as_ptr(), o, n);
        }
    }
}

extern "C" fn process_replacing(effect: *mut AEffect, inputs: *const *const f32, outputs: *const *mut f32, frames: i32) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { run(effect, inputs, outputs, frames) }));
}

extern "C" fn process_double(_e: *mut AEffect, _i: *const *const f64, _o: *const *mut f64, _n: i32) {}

extern "C" fn set_parameter(effect: *mut AEffect, index: i32, value: f32) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(st) = state(effect) {
            if let Some(p) = st.params.get(index as usize) {
                let v = if value.is_finite() { value.clamp(0., 1.) } else { 0. };
                p.store(v.to_bits(), Ordering::Relaxed);
                editor::refresh(st, index as usize);
            }
        }
    }));
}

extern "C" fn get_parameter(effect: *mut AEffect, index: i32) -> f32 {
    catch_unwind(AssertUnwindSafe(|| {
        state(effect)
            .filter(|_| (index as usize) < N_PARAMS)
            .map(|st| st.param(index as usize))
            .unwrap_or(0.)
    }))
    .unwrap_or(0.)
}

#[no_mangle]
pub extern "C" fn VSTPluginMain(host: Option<HostCallback>) -> *mut AEffect {
    catch_unwind(|| {
        worker::start();
        dlog!("VSTPluginMain (host callback {})", if host.is_some() { "set" } else { "null" });
        let effect = Box::into_raw(Box::new(AEffect {
            magic: MAGIC,
            dispatcher,
            process: process_replacing,
            set_parameter,
            get_parameter,
            num_programs: 1,
            num_params: N_PARAMS as i32,
            num_inputs: 2,
            num_outputs: 2,
            flags: FLAG_CAN_REPLACING | FLAG_HAS_EDITOR,
            resvd1: 0,
            resvd2: 0,
            initial_delay: nominal_latency(Model::Quality),
            real_qualities: 0,
            off_qualities: 0,
            io_ratio: 1.,
            object: ptr::null_mut(),
            user: ptr::null_mut(),
            unique_id: UNIQUE_ID,
            version: 110,
            process_replacing,
            process_double_replacing: process_double,
            future: [0; 56],
        }));
        let st = Box::new(State {
            params: std::array::from_fn(|i| AtomicU32::new(default_normalized(i).to_bits())),
            host,
            effect,
            editor_hwnd: AtomicIsize::new(0),
            dsp: Mutex::new(Dsp {
                engine: None,
                loading: None,
                failed: None,
                sample_rate: MODEL_SR as f32,
                mono_in: Vec::with_capacity(FIFO_CAPACITY),
                mono_out: Vec::with_capacity(FIFO_CAPACITY),
                logged_first_process: false,
                was_learning: false,
                samples_since_save: 0,
                profile_load_tried: false,
            }),
        });
        // SAFETY: effect was just created above and isn't visible to anyone yet.
        unsafe { (*effect).object = Box::into_raw(st) as *mut c_void };
        // The AEffect is leaked on purpose: hosts may touch it after effClose.
        effect
    })
    .unwrap_or(ptr::null_mut())
}
