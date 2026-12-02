//! Pause Cleanup: a gentle downward expander after DeepFilterNet.
//!
//! DeepFilterNet leaves faint residue between sentences (keyboard, mouse,
//! room), typically 30-40 dB below speech. This pushes it further down without
//! touching speech:
//! - The threshold follows your speech: it sits 25 dB (`BELOW_SPEECH_DB`) under the
//!   tracked speech peak level, so quiet and loud mics both work.
//! - Below the threshold the level is expanded 4:1 with a soft knee, and the
//!   cut is capped at the slider value, so pauses get quiet, not dead.
//! - After anything above the threshold it holds open for 150 ms, then fades
//!   down over ~200 ms, so soft word endings and breaths aren't clipped. It
//!   reopens within a few ms.
//!
//! Works per 480-sample hop, in place, with no allocations and no added delay.

const SR: f64 = 48_000.;

pub struct Cleanup {
    /// Tracked speech peak level, dBFS.
    speech_db: f64,
    /// Hops left before the gain may fall again.
    hold: u32,
    /// Current (smoothed) gain in dB, <= 0.
    gain_db: f64,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleanup {
    const RATIO: f64 = 4.;
    const KNEE_DB: f64 = 6.;
    /// Threshold = speech peak level minus this.
    const BELOW_SPEECH_DB: f64 = 25.;
    const THRESH_MIN_DB: f64 = -75.;
    const THRESH_MAX_DB: f64 = -40.;
    /// Starting guess for the speech level, before any speech was heard.
    const SPEECH_START_DB: f64 = -35.;
    const HOLD_HOPS: u32 = 15; // 150 ms
    const OPEN_S: f64 = 0.003;
    const CLOSE_S: f64 = 0.200;

    pub fn new() -> Self {
        Self { speech_db: Self::SPEECH_START_DB, hold: 0, gain_db: 0. }
    }

    /// Forget the gain state (keeps the learned speech level).
    pub fn reset(&mut self) {
        self.hold = 0;
        self.gain_db = 0.;
    }

    pub fn threshold_db(&self) -> f64 {
        (self.speech_db - Self::BELOW_SPEECH_DB).clamp(Self::THRESH_MIN_DB, Self::THRESH_MAX_DB)
    }

    /// Gain in dB (<= 0) for a hop `over` dB above (negative: below) the threshold.
    fn expander_db(over: f64) -> f64 {
        let half = Self::KNEE_DB / 2.;
        if over >= half {
            0.
        } else if over <= -half {
            (Self::RATIO - 1.) * over
        } else {
            // Quadratic soft knee joining the two lines smoothly.
            let d = half - over;
            -(Self::RATIO - 1.) * d * d / (2. * Self::KNEE_DB)
        }
    }

    /// Process one hop in place. `range_db` is the maximum cut; 0 = off.
    pub fn process_hop(&mut self, x: &mut [f32], range_db: f32) {
        if x.is_empty() {
            return;
        }
        let power = x.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / x.len() as f64;
        let level = 10. * (power + 1e-13).log10();
        let thr = self.threshold_db();

        // Follow the speech peaks: rise quickly, fall very slowly, and only
        // learn from hops that are clearly speech (not residue).
        if level > thr + 10. {
            let rate = if level > self.speech_db { 0.2 } else { 0.002 };
            self.speech_db += rate * (level - self.speech_db);
        }

        if level > thr {
            self.hold = Self::HOLD_HOPS;
        } else if self.hold > 0 {
            self.hold -= 1;
        }

        if range_db <= 0. {
            self.gain_db = 0.;
            return;
        }
        let target = if self.hold > 0 { 0. } else { Self::expander_db(level - thr).max(-(range_db as f64)) };

        let open = (-1. / (Self::OPEN_S * SR)).exp();
        let close = (-1. / (Self::CLOSE_S * SR)).exp();
        let k = std::f64::consts::LN_10 / 20.;
        let mut g = self.gain_db;
        if g == 0. && target == 0. {
            return; // fully open: leave the audio bit-identical
        }
        for s in x.iter_mut() {
            let c = if target > g { open } else { close };
            g = target + c * (g - target);
            *s = (*s as f64 * (g * k).exp()) as f32;
        }
        // Snap to exactly open once within 0.001 dB.
        self.gain_db = if g > -0.001 && target == 0. { 0. } else { g };
    }
}
