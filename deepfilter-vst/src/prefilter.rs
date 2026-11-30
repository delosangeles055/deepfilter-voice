//! Classic DSP that runs before DeepFilterNet:
//! - `Hum`: learns the mains hum (frequency + harmonics) and subtracts it.
//! - `Subtractor`: ReaFIR-style spectral subtraction against a learned noise
//!   profile ("Noise Learn" while you're quiet, then "Noise Subtract").
//! - `Profile`: the learned noise spectrum, shared by all plugin instances in a
//!   process and saved to disk, because Equalizer APO recreates the plugin every
//!   time a setting changes.

use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

// ---------------------------------------------------------------- hum notches

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HumMode {
    Off,
    Hz50,
    Hz60,
}

impl HumMode {
    pub fn name(self) -> &'static str {
        match self {
            HumMode::Off => "Off",
            HumMode::Hz50 => "50 Hz",
            HumMode::Hz60 => "60 Hz",
        }
    }
    fn base(self) -> Option<f32> {
        match self {
            HumMode::Off => None,
            HumMode::Hz50 => Some(50.),
            HumMode::Hz60 => Some(60.),
        }
    }
}

struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// RBJ notch, `bw_hz` wide.
    fn notch(f: f32, bw_hz: f32, sr: f32) -> Self {
        let w0 = 2. * PI * f / sr;
        let q = f / bw_hz;
        let alpha = w0.sin() / (2. * q);
        let a0 = 1. + alpha;
        Self {
            b0: 1. / a0,
            b1: -2. * w0.cos() / a0,
            b2: 1. / a0,
            a1: -2. * w0.cos() / a0,
            a2: (1. - alpha) / a0,
            z1: 0.,
            z2: 0.,
        }
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        // Transposed direct form II.
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Version 1 hum remover: fixed 4 Hz notch filters. Kept only for comparison
/// tests. Its notches ring after every sound, which made voices sound thin and
/// echoey ("in the kitchen").
pub struct HumNotch {
    mode: HumMode,
    sr: f32,
    filters: Vec<Biquad>,
}

impl HumNotch {
    pub const HARMONICS: usize = 16;

    pub fn new() -> Self {
        Self { mode: HumMode::Off, sr: 0., filters: Vec::new() }
    }

    pub fn process(&mut self, x: &mut [f32], mode: HumMode, sr: f32) {
        if mode != self.mode || sr != self.sr {
            self.mode = mode;
            self.sr = sr;
            self.filters.clear();
            if let Some(f0) = mode.base() {
                for k in 1..=Self::HARMONICS {
                    let f = f0 * k as f32;
                    if f > 1000. || f >= sr * 0.45 {
                        break;
                    }
                    // 4 Hz wide: mains drifts by well under 1 Hz, and so little
                    // is removed that voices don't change.
                    self.filters.push(Biquad::notch(f, 4., sr));
                }
            }
        }
        if self.filters.is_empty() {
            return;
        }
        for s in x.iter_mut() {
            let mut v = *s;
            for f in self.filters.iter_mut() {
                v = f.run(v);
            }
            // Keep filter state clean if the input ever goes bad.
            *s = if v.is_finite() { v } else { 0. };
        }
        for f in self.filters.iter_mut() {
            if !f.z1.is_finite() || !f.z2.is_finite() {
                f.z1 = 0.;
                f.z2 = 0.;
            }
        }
    }
}

/// Removes mains hum by learning it and subtracting a copy.
///
/// The hum is modelled as sine waves at the mains frequency and its harmonics
/// (up to 1 kHz), each with its own learned amplitude and phase (an adaptive
/// LMS canceller, done in f64). The learned copy is subtracted from the input.
///
/// Learning happens only in hops that are clearly just hum and background
/// (checked before the hop is processed, with a 150 ms hold after anything
/// louder). During speech, clicks or any other sound the copy is frozen, so the
/// remover is a pure subtraction of fixed tones: it can't filter the voice and
/// nothing rings. To stay in step with the mains while frozen, it also measures
/// how fast the learned hum drifts in phase during quiet hops and retunes its
/// oscillators (the mains wanders by a few hundredths of a Hz).
pub struct Hum {
    mode: HumMode,
    /// Per harmonic: oscillator (cos, sin), per-sample rotation, weights.
    /// Fixed arrays so processing never allocates; only the first `n` are used.
    osc: [[f64; 2]; Self::HARMONICS],
    rot: [[f64; 2]; Self::HARMONICS],
    w: [[f64; 2]; Self::HARMONICS],
    /// Number of harmonics in use (those at or below 1 kHz), 0 when off.
    n: usize,
    /// Frequency correction in Hz applied to the base frequency.
    detune: f64,
    /// Loudness detectors that hum can't fool:
    /// - `hp`: residual above 1 kHz (above every hum harmonic we model) per hop;
    ///   reacts instantly to speech and clicks.
    /// - `avg`: full-band residual averaged over the last 100 ms, a whole number
    ///   of 50 and 60 Hz cycles, so the hum's own waveform doesn't make it swing.
    /// Each has a floor = quietest recent value.
    hp: Biquad64,
    recent: [f64; 10],
    recent_i: usize,
    hops_seen: u32,
    floor_hp: f64,
    floor_avg: f64,
    /// Hops left before learning may resume after a loud hop.
    hold: u32,
    since_renorm: usize,
}

/// f64 high-pass biquad (RBJ, Q 0.707) for the loudness detector.
struct Biquad64 {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad64 {
    fn highpass(f: f64, sr: f64) -> Self {
        let w0 = 2. * std::f64::consts::PI * f / sr;
        let alpha = w0.sin() / (2. * std::f64::consts::FRAC_1_SQRT_2);
        let c = w0.cos();
        let a0 = 1. + alpha;
        Self {
            b: [(1. + c) / 2. / a0, -(1. + c) / a0, (1. + c) / 2. / a0],
            a: [-2. * c / a0, (1. - alpha) / a0],
            z: [0., 0.],
        }
    }
    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

impl Hum {
    pub const HARMONICS: usize = 16;
    const SR: f64 = 48_000.;
    /// LMS step: time constant = 2 / mu samples (reference power 0.5) = 100 ms.
    const MU: f64 = 2. / (0.100 * Self::SR);
    /// Learn only when a hop is within this factor of the floor (about 5 dB).
    const QUIET_RATIO: f64 = 3.;
    /// A hop this much above the floor (10 dB) starts the hold.
    const LOUD_RATIO: f64 = 10.;
    const HOLD_HOPS: u32 = 15; // 150 ms
    /// The floor rises by about 1 dB per 5 s when nothing quieter comes along.
    /// Slow on purpose: during long stretches of speech a faster rise lets
    /// quiet syllables pass as "quiet" and get learned as hum.
    const FLOOR_RISE: f64 = 1.00046;
    const MAX_DETUNE: f64 = 0.5;
    /// How much of each measured drift error to correct per quiet hop.
    const DETUNE_GAIN: f64 = 0.05;

    pub fn new() -> Self {
        Self {
            mode: HumMode::Off,
            osc: [[1., 0.]; Self::HARMONICS],
            rot: [[1., 0.]; Self::HARMONICS],
            w: [[0., 0.]; Self::HARMONICS],
            n: 0,
            detune: 0.,
            hp: Biquad64::highpass(1100., Self::SR),
            recent: [0.; 10],
            recent_i: 0,
            hops_seen: 0,
            floor_hp: 0.,
            floor_avg: 0.,
            hold: 0,
            since_renorm: 0,
        }
    }

    fn base(&self) -> f64 {
        self.mode.base().unwrap_or(0.) as f64 + self.detune
    }

    fn set_rotations(&mut self) {
        let f0 = self.base();
        for (k, r) in self.rot[..self.n].iter_mut().enumerate() {
            let step = 2. * std::f64::consts::PI * f0 * (k + 1) as f64 / Self::SR;
            *r = [step.cos(), step.sin()];
        }
    }

    fn rebuild(&mut self, mode: HumMode) {
        *self = Self::new();
        self.mode = mode;
        if let Some(f0) = mode.base() {
            for k in 1..=Self::HARMONICS {
                if f0 * k as f32 > 1000. {
                    break;
                }
                self.n = k;
            }
        }
        self.set_rotations();
    }

    /// For tests: detune, floor and learned amplitude per harmonic.
    pub fn debug(&self) -> String {
        let amps: Vec<String> = self.w[..self.n].iter().map(|w| format!("{:.4}", (w[0] * w[0] + w[1] * w[1]).sqrt())).collect();
        format!("detune {:+.4} Hz, floors {:.1e}/{:.1e}, hold {}, amps [{}]", self.detune, self.floor_hp, self.floor_avg, self.hold, amps.join(" "))
    }

    /// Learned complex amplitude of harmonic k: its angle advances at the rate
    /// the real hum runs ahead of our oscillator.
    fn phasor(w: &[f64; 2]) -> (f64, f64) {
        (w[0], -w[1])
    }

    /// Process one 10 ms hop (480 samples at 48 kHz) in place.
    pub fn process_hop(&mut self, x: &mut [f32], mode: HumMode) {
        if mode != self.mode {
            self.rebuild(mode);
        }
        let n_h = self.n;
        if n_h == 0 {
            return;
        }

        // 1. How loud is this hop once the current hum copy is removed?
        let mut osc = self.osc; // copy on the stack
        let (mut p, mut p_hp) = (0., 0.);
        for &s in x.iter() {
            let input = if s.is_finite() { s as f64 } else { 0. };
            let mut est = 0.;
            for ((o, w), r) in osc[..n_h].iter_mut().zip(&self.w[..n_h]).zip(&self.rot[..n_h]) {
                est += w[0] * o[0] + w[1] * o[1];
                *o = [o[0] * r[0] - o[1] * r[1], o[0] * r[1] + o[1] * r[0]];
            }
            let e = input - est;
            p += e * e;
            let h = self.hp.run(e);
            p_hp += h * h;
        }
        let n = x.len().max(1) as f64;
        p /= n;
        p_hp /= n;
        self.recent[self.recent_i] = p;
        self.recent_i = (self.recent_i + 1) % self.recent.len();
        let avg = self.recent.iter().sum::<f64>() / self.recent.len() as f64;

        // 2. Decide whether this hop is safe to learn from.
        self.hops_seen = self.hops_seen.saturating_add(1);
        let learn = if self.hops_seen <= self.recent.len() as u32 {
            // Fill the 100 ms window first.
            self.floor_hp = p_hp;
            self.floor_avg = avg;
            false
        } else {
            let tiny = 1e-14; // ~ -140 dBFS: digital silence is not "loud"
            let quiet = p_hp <= self.floor_hp * Self::QUIET_RATIO + tiny
                && avg <= self.floor_avg * Self::QUIET_RATIO + tiny;
            if p_hp > self.floor_hp * Self::LOUD_RATIO + tiny || avg > self.floor_avg * Self::LOUD_RATIO + tiny {
                self.hold = Self::HOLD_HOPS;
            } else if self.hold > 0 {
                self.hold -= 1;
            }
            self.floor_hp = if p_hp < self.floor_hp { p_hp } else { self.floor_hp * Self::FLOOR_RISE };
            self.floor_avg = if avg < self.floor_avg { avg } else { self.floor_avg * Self::FLOOR_RISE };
            quiet && self.hold == 0
        };

        // 3. Subtract the hum copy; learn only in quiet hops.
        let before: [(f64, f64); Self::HARMONICS] = std::array::from_fn(|k| Self::phasor(&self.w[k]));
        let mu = if learn { Self::MU } else { 0. };
        for s in x.iter_mut() {
            let input = if s.is_finite() { *s as f64 } else { 0. };
            let mut est = 0.;
            for (o, w) in self.osc[..n_h].iter().zip(&self.w[..n_h]) {
                est += w[0] * o[0] + w[1] * o[1];
            }
            let e = input - est;
            for ((o, w), r) in self.osc[..n_h].iter_mut().zip(self.w[..n_h].iter_mut()).zip(&self.rot[..n_h]) {
                if learn {
                    w[0] += mu * e * o[0];
                    w[1] += mu * e * o[1];
                }
                *o = [o[0] * r[0] - o[1] * r[1], o[0] * r[1] + o[1] * r[0]];
            }
            *s = e as f32;
        }

        // 4. Track mains drift from the strongest reliably learned harmonic.
        if learn {
            let mut best: Option<(usize, f64)> = None;
            for (k, w) in self.w[..n_h].iter().enumerate() {
                let pow = 0.5 * (w[0] * w[0] + w[1] * w[1]);
                if pow > self.floor_avg * 2. && best.map_or(true, |(_, bp)| pow > bp) {
                    best = Some((k, pow));
                }
            }
            if let Some((k, _)) = best {
                let (a0, b0) = before[k];
                let (a1, b1) = Self::phasor(&self.w[k]);
                // angle(after * conj(before))
                let d = (b1 * a0 - a1 * b0).atan2(a1 * a0 + b1 * b0);
                let hop_s = x.len() as f64 / Self::SR;
                let err_hz = d / (2. * std::f64::consts::PI * (k + 1) as f64 * hop_s);
                let new = (self.detune + Self::DETUNE_GAIN * err_hz).clamp(-Self::MAX_DETUNE, Self::MAX_DETUNE);
                if (new - self.detune).abs() > 1e-6 {
                    self.detune = new;
                    self.set_rotations();
                }
            }
        }

        // Keep oscillators at unit length and recover from numeric trouble.
        self.since_renorm += x.len();
        if self.since_renorm >= 4800 {
            self.since_renorm = 0;
            for o in self.osc[..n_h].iter_mut() {
                let m = (o[0] * o[0] + o[1] * o[1]).sqrt();
                *o = if m.is_finite() && m > 0.5 { [o[0] / m, o[1] / m] } else { [1., 0.] };
            }
        }
        if self.w[..n_h].iter().any(|w| !w[0].is_finite() || !w[1].is_finite()) || !self.detune.is_finite() {
            let m = self.mode;
            self.rebuild(m);
        }
    }
}

// ------------------------------------------------------------- noise profile

pub const FRAME: usize = 960; // 20 ms at 48 kHz
pub const HOP: usize = 480; // 10 ms, same as DeepFilterNet
pub const BINS: usize = FRAME / 2 + 1;

#[derive(Clone)]
pub struct Profile {
    /// Sum of noise power per FFT bin, divide by `frames` for the mean.
    pub sum: Vec<f32>,
    pub frames: u32,
}

impl Profile {
    pub fn new() -> Self {
        Self { sum: vec![0.; BINS], frames: 0 }
    }
    pub fn is_usable(&self) -> bool {
        // at least 0.5 s of noise
        self.frames >= 50
    }
    pub fn seconds(&self) -> f32 {
        self.frames as f32 * HOP as f32 / 48_000.
    }

    pub fn path() -> PathBuf {
        // ProgramData is shared between the audio engine (LOCAL SERVICE) and
        // the Equalizer APO editor (you), so both see the same profile.
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("DeepFilterVoice").join("noise_profile.bin")
    }

    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut bytes = Vec::with_capacity(8 + BINS * 4);
        bytes.extend_from_slice(b"DFVN");
        bytes.extend_from_slice(&self.frames.to_le_bytes());
        for v in &self.sum {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        // Write then rename, so a reader never sees a half-written file.
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &p)
    }

    pub fn load() -> Option<Self> {
        let b = std::fs::read(Self::path()).ok()?;
        if b.len() != 8 + BINS * 4 || &b[..4] != b"DFVN" {
            return None;
        }
        let frames = u32::from_le_bytes(b[4..8].try_into().ok()?);
        let sum = b[8..]
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect::<Vec<_>>();
        if sum.iter().any(|v| !v.is_finite() || *v < 0.) {
            return None;
        }
        Some(Self { sum, frames })
    }
}

// ------------------------------------------------------- spectral subtraction

/// Processes one 480-sample hop at a time and returns it 480 samples later
/// (10 ms delay). sqrt-Hann analysis and synthesis windows at 50% overlap add
/// back up to exactly 1, so with no subtraction the signal is unchanged apart
/// from the delay.
pub struct Subtractor {
    window: Vec<f32>,
    frame: Vec<f32>,
    ola: Vec<f32>,
    time: Vec<f32>,
    spec: Vec<Complex32>,
    scratch_f: Vec<Complex32>,
    scratch_i: Vec<Complex32>,
    gains: Vec<f32>,
    /// Mean noise power per bin, copied from the profile whenever it's
    /// available. Used when the shared profile is busy (another thread holds
    /// it), so a missed lock never lets a hop of noise through.
    noise: Vec<f32>,
    noise_ok: bool,
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
}

impl Subtractor {
    pub const LATENCY: usize = HOP;

    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FRAME);
        let ifft = planner.plan_fft_inverse(FRAME);
        let window = (0..FRAME)
            .map(|i| (0.5 - 0.5 * (2. * PI * i as f32 / FRAME as f32).cos()).sqrt())
            .collect();
        Self {
            window,
            frame: vec![0.; FRAME],
            ola: vec![0.; FRAME],
            time: vec![0.; FRAME],
            spec: fft.make_output_vec(),
            scratch_f: fft.make_scratch_vec(),
            scratch_i: ifft.make_scratch_vec(),
            gains: vec![1.; BINS],
            noise: vec![0.; BINS],
            noise_ok: false,
            fft,
            ifft,
        }
    }

    pub fn reset(&mut self) {
        self.frame.iter_mut().for_each(|v| *v = 0.);
        self.ola.iter_mut().for_each(|v| *v = 0.);
        self.gains.iter_mut().for_each(|v| *v = 1.);
        self.noise_ok = false;
    }

    /// `hop` is replaced in place by the processed (delayed) hop.
    /// `strength` 0..1. While `learn` is set, the hop's spectrum is added to
    /// `profile`. `None` means the profile is unavailable right now: the last
    /// copy is used.
    pub fn process_hop(&mut self, hop: &mut [f32], strength: f32, profile: Option<&mut Profile>, learn: bool) {
        debug_assert_eq!(hop.len(), HOP);
        self.frame.copy_within(HOP.., 0);
        self.frame[FRAME - HOP..].copy_from_slice(hop);
        for ((t, &f), &w) in self.time.iter_mut().zip(&self.frame).zip(&self.window) {
            *t = f * w;
        }
        if self.fft.process_with_scratch(&mut self.time, &mut self.spec, &mut self.scratch_f).is_err() {
            return;
        }

        if learn {
            if let Some(p) = profile {
                for (s, c) in p.sum.iter_mut().zip(&self.spec) {
                    *s += c.norm_sqr();
                }
                p.frames = p.frames.saturating_add(1);
            }
            // Leave audio untouched while learning.
            self.gains.iter_mut().for_each(|g| *g = 1.);
        } else {
            if let Some(p) = profile {
                self.noise_ok = p.is_usable();
                if self.noise_ok {
                    let inv = 1. / p.frames as f32;
                    for (n, &s) in self.noise.iter_mut().zip(&p.sum) {
                        *n = s * inv;
                    }
                }
            }
            if strength > 0. && self.noise_ok {
                // Over-subtraction factor and gain floor grow with strength:
                // at 100% noise is subtracted 2x and bins may drop by up to 24 dB.
                let over = 2. * strength;
                let floor = 10f32.powf(-24. * strength / 20.);
                for (k, (g, c)) in self.gains.iter_mut().zip(&self.spec).enumerate() {
                    let noise = self.noise[k];
                    let power = c.norm_sqr().max(1e-20);
                    let raw = (1. - over * noise / power).max(floor);
                    // Fast attack, slow release: limits "musical noise" chirps.
                    *g = if raw < *g { 0.5 * *g + 0.5 * raw } else { 0.8 * *g + 0.2 * raw };
                }
            } else {
                self.gains.iter_mut().for_each(|g| *g = 1.);
            }
        }
        // Light smoothing across neighbouring bins, also against musical noise.
        let g = &self.gains;
        for (k, c) in self.spec.iter_mut().enumerate() {
            let lo = g[k.saturating_sub(1)];
            let hi = g[(k + 1).min(BINS - 1)];
            *c *= 0.25 * lo + 0.5 * g[k] + 0.25 * hi;
        }
        // DC and Nyquist must be real for the inverse transform.
        self.spec[0].im = 0.;
        self.spec[BINS - 1].im = 0.;
        if self.ifft.process_with_scratch(&mut self.spec, &mut self.time, &mut self.scratch_i).is_err() {
            return;
        }
        let norm = 1. / FRAME as f32;
        for ((o, &t), &w) in self.ola.iter_mut().zip(&self.time).zip(&self.window) {
            *o += t * w * norm;
        }
        hop.copy_from_slice(&self.ola[..HOP]);
        self.ola.copy_within(HOP.., 0);
        self.ola[FRAME - HOP..].iter_mut().for_each(|v| *v = 0.);
    }
}
