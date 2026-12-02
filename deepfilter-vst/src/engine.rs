//! Block-size independent wrapper around DeepFilterNet's frame processor.
//!
//! The host can hand us any number of samples per call. DeepFilterNet works on
//! fixed 480-sample hops at 48 kHz, so input goes into a FIFO, every full hop is
//! enhanced, and output comes out of a second FIFO that starts with one hop of
//! silence. That one hop of headroom guarantees the output FIFO never runs dry,
//! whatever block sizes the host uses.

use std::collections::VecDeque;

use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::Array2;

use crate::cleanup::Cleanup;
use crate::prefilter::{self, Hum, HumMode, Profile, Subtractor};

pub const MODEL_SR: usize = 48_000;
/// Pre-allocated FIFO size in samples (about 340 ms at 48 kHz).
pub const FIFO_CAPACITY: usize = 16384;

/// Which DeepFilterNet3 network to run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    /// Standard DFN3: looks 2 frames (20 ms) ahead, so word endings are judged
    /// with context. Fewer "robotic" tails. 40 ms total delay.
    Quality,
    /// DFN3 low-latency: no lookahead. 20 ms total delay, more artifacts at the
    /// ends of words and sentences.
    LowLatency,
}

impl Model {
    fn bytes(self) -> &'static [u8] {
        match self {
            Model::Quality => include_bytes!("../../DeepFilterNet/models/DeepFilterNet3_onnx.tar.gz"),
            Model::LowLatency => include_bytes!("../../DeepFilterNet/models/DeepFilterNet3_ll_onnx.tar.gz"),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Model::Quality => "Quality",
            Model::LowLatency => "Low latency",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    /// Maximum noise reduction in dB. 100 = unlimited.
    pub atten_lim_db: f32,
    /// Post-filter strength, 0 = off. Up to 0.05.
    pub pf_beta: f32,
    pub min_db_thresh: f32,
    pub max_db_erb_thresh: f32,
    pub max_db_df_thresh: f32,
    /// Linear output gain.
    pub out_gain: f32,
    /// Spectral subtraction strength 0..1 against the learned noise profile.
    pub noise_strength: f32,
    /// Add incoming audio to the noise profile (only while you're quiet).
    pub noise_learn: bool,
    pub hum: HumMode,
    /// Pause Cleanup maximum cut in dB, 0 = off.
    pub cleanup_db: f32,
}

impl Settings {
    pub fn uses_subtractor(&self) -> bool {
        self.noise_learn || self.noise_strength > 0.
    }
}

impl Default for Settings {
    /// Smoother than DeepFilterNet's own defaults (-10 / 30 / 20): with those,
    /// the network switches between "mute", "ERB only" and "full" processing
    /// from one 10 ms frame to the next as speech fades out, which is audible
    /// as glitches at sentence ends. A low min threshold and high max thresholds
    /// keep it in full processing all the time.
    fn default() -> Self {
        Self {
            atten_lim_db: 100.,
            pf_beta: 0.,
            min_db_thresh: -15.,
            max_db_erb_thresh: 35.,
            max_db_df_thresh: 35.,
            out_gain: 1.,
            noise_strength: 0.,
            noise_learn: false,
            hum: HumMode::Off,
            cleanup_db: 0.,
        }
    }
}

pub struct Engine {
    df: DfTract,
    hop: usize,
    in_fifo: VecDeque<f32>,
    out_fifo: VecDeque<f32>,
    in_frame: Array2<f32>,
    out_frame: Array2<f32>,
    applied: Settings,
    /// Delay of the DeepFilterNet path alone, in samples.
    pub latency: usize,
    pub model: Model,
    sub: Subtractor,
    sub_active: bool,
    hum: Hum,
    cleanup: Cleanup,
}

impl Engine {
    pub fn new(model: Model) -> Result<Self, String> {
        let rp = RuntimeParams::default_with_ch(1);
        let dfp = DfParams::from_bytes(model.bytes()).map_err(|e| e.to_string())?;
        let mut df = DfTract::new(dfp, &rp).map_err(|e| e.to_string())?;
        let d = Settings::default();
        df.min_db_thresh = d.min_db_thresh;
        df.max_db_erb_thresh = d.max_db_erb_thresh;
        df.max_db_df_thresh = d.max_db_df_thresh;
        let hop = df.hop_size;
        // FIFO headroom (1 hop) + STFT overlap (fft - hop) + model lookahead.
        let latency = hop + (df.fft_size - df.hop_size) + df.lookahead * hop;
        let mut e = Self {
            hop,
            // Room for host blocks up to FIFO_CAPACITY - 2 hops without the
            // audio thread ever reallocating.
            in_fifo: VecDeque::with_capacity(FIFO_CAPACITY),
            out_fifo: VecDeque::with_capacity(FIFO_CAPACITY),
            in_frame: Array2::zeros((1, hop)),
            out_frame: Array2::zeros((1, hop)),
            applied: Settings::default(),
            latency,
            model,
            df,
            sub: Subtractor::new(),
            sub_active: false,
            hum: Hum::new(),
            cleanup: Cleanup::new(),
        };
        if hop != prefilter::HOP {
            return Err(format!("unexpected model hop size {hop}"));
        }
        e.reset_buffers();
        Ok(e)
    }

    /// Total delay for these settings: the noise subtractor adds one hop.
    pub fn latency_for(&self, s: &Settings) -> usize {
        self.latency + if s.uses_subtractor() { Subtractor::LATENCY } else { 0 }
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    pub fn reset_buffers(&mut self) {
        self.in_fifo.clear();
        self.out_fifo.clear();
        self.out_fifo.extend(std::iter::repeat(0.).take(self.hop));
        self.sub.reset();
        self.cleanup.reset();
    }

    fn apply(&mut self, s: &Settings) {
        if s.atten_lim_db != self.applied.atten_lim_db {
            self.df.set_atten_lim(s.atten_lim_db);
        }
        if s.pf_beta != self.applied.pf_beta {
            self.df.set_pf_beta(s.pf_beta);
        }
        self.df.min_db_thresh = s.min_db_thresh;
        self.df.max_db_erb_thresh = s.max_db_erb_thresh;
        self.df.max_db_df_thresh = s.max_db_df_thresh;
        self.applied = *s;
    }

    /// Process one host block of mono audio. `input` and `output` must have equal length.
    /// `profile` is the learned noise profile (needed for Noise Learn/Subtract).
    pub fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        s: &Settings,
        mut profile: Option<&mut Profile>,
    ) -> Result<(), String> {
        if *s != self.applied {
            self.apply(s);
        }
        let want_sub = s.uses_subtractor();
        if want_sub != self.sub_active {
            self.sub_active = want_sub;
            self.sub.reset();
        }
        self.in_fifo.extend(input.iter().copied());
        while self.in_fifo.len() >= self.hop {
            for (dst, src) in self.in_frame.iter_mut().zip(self.in_fifo.drain(..self.hop)) {
                // Guard the model against NaN/inf coming from a broken driver.
                *dst = if src.is_finite() { src } else { 0. };
            }
            if let Some(hop) = self.in_frame.as_slice_mut() {
                // Hum first (no added delay), so the noise profile and the
                // network never see it.
                self.hum.process_hop(hop, s.hum);
            }
            if self.sub_active {
                if let Some(hop) = self.in_frame.as_slice_mut() {
                    self.sub.process_hop(hop, s.noise_strength, profile.as_deref_mut(), s.noise_learn);
                }
            }
            self.df
                .process(self.in_frame.view(), self.out_frame.view_mut())
                .map_err(|e| e.to_string())?;
            if let Some(hop) = self.out_frame.as_slice_mut() {
                // After the network, so it only sees what DeepFilterNet left.
                self.cleanup.process_hop(hop, s.cleanup_db);
            }
            self.out_fifo.extend(self.out_frame.iter().copied());
        }
        let g = s.out_gain;
        for o in output.iter_mut() {
            *o = self.out_fifo.pop_front().unwrap_or(0.) * g;
        }
        Ok(())
    }
}
