//! DeepFilter Voice: DeepFilterNet3 (low latency) noise suppression as a VST2 plugin.
//!
//! The VST2 C ABI is implemented by hand (see `vst2`) instead of using the
//! unmaintained `vst` crate, because hosts such as Equalizer APO keep using the
//! AEffect pointer around and after `effClose`, which made that crate crash.
//!
//! Processing is mono: all input channels are averaged, cleaned once and written
//! to every output channel. USB/headset mics appear in Windows as 2 identical
//! channels, so this halves CPU use compared with cleaning each channel.

mod cleanup;
pub mod engine;
mod editor;
mod log;
pub mod prefilter;
mod vst2;

use engine::{Model, Settings};
use prefilter::HumMode;

pub const N_PARAMS: usize = 11;
pub const P_MODEL: usize = 6;
pub const P_HUM: usize = 7;
pub const P_LEARN: usize = 8;
pub const P_SUB: usize = 9;
pub const P_CLEAN: usize = 10;

pub struct ParamSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

pub const SPECS: [ParamSpec; N_PARAMS] = [
    ParamSpec { name: "Attenuation Limit", label: "dB", min: 6., max: 100., default: 100. },
    ParamSpec { name: "Post Filter", label: "", min: 0., max: 0.05, default: 0. },
    ParamSpec { name: "Min Proc Thresh", label: "dB", min: -15., max: 35., default: -15. },
    ParamSpec { name: "Max ERB Thresh", label: "dB", min: -15., max: 35., default: 35. },
    ParamSpec { name: "Max DF Thresh", label: "dB", min: -15., max: 35., default: 35. },
    ParamSpec { name: "Output Gain", label: "dB", min: -12., max: 12., default: 0. },
    ParamSpec { name: "Model", label: "", min: 0., max: 1., default: 0. },
    ParamSpec { name: "Hum Remover", label: "", min: 0., max: 1., default: 0. },
    ParamSpec { name: "Noise Learn", label: "", min: 0., max: 1., default: 0. },
    ParamSpec { name: "Noise Subtract", label: "%", min: 0., max: 100., default: 0. },
    ParamSpec { name: "Pause Cleanup", label: "dB", min: 0., max: 30., default: 0. },
];

/// Slider steps in the settings window for each parameter.
pub fn param_steps(i: usize) -> i32 {
    match i {
        P_MODEL | P_LEARN => 1,
        P_HUM => 2,
        P_SUB => 20, // 5% steps
        P_CLEAN => 30, // 1 dB steps
        0 => 94,     // 6..100 dB in 1 dB steps
        1 => 50,     // 0..0.05 in 0.001 steps
        2..=4 => 50, // -15..35 dB in 1 dB steps
        5 => 48,     // -12..+12 dB in 0.5 dB steps
        _ => 100,
    }
}

pub fn hum_from(norm: &[f32; N_PARAMS]) -> HumMode {
    match (norm[P_HUM] * 2.).round() as i32 {
        1 => HumMode::Hz50,
        2 => HumMode::Hz60,
        _ => HumMode::Off,
    }
}

pub fn model_from(norm: &[f32; N_PARAMS]) -> Model {
    if norm[P_MODEL] >= 0.5 {
        Model::LowLatency
    } else {
        Model::Quality
    }
}

pub fn default_normalized(i: usize) -> f32 {
    let s = &SPECS[i];
    (s.default - s.min) / (s.max - s.min)
}

fn plain(norm: &[f32; N_PARAMS], i: usize) -> f32 {
    let s = &SPECS[i];
    s.min + norm[i].clamp(0., 1.) * (s.max - s.min)
}

/// Turn normalized 0..1 host values into engine settings. Values are rounded so
/// host-side jitter doesn't keep re-applying them.
pub fn settings_from(norm: &[f32; N_PARAMS]) -> Settings {
    Settings {
        atten_lim_db: plain(norm, 0).round(),
        pf_beta: (plain(norm, 1) * 1000.).round() / 1000.,
        min_db_thresh: plain(norm, 2).round(),
        max_db_erb_thresh: plain(norm, 3).round(),
        max_db_df_thresh: plain(norm, 4).round(),
        out_gain: 10f32.powf(((plain(norm, 5) * 2.).round() / 2.) / 20.),
        noise_strength: (norm[P_SUB].clamp(0., 1.) * 20.).round() / 20.,
        noise_learn: norm[P_LEARN] >= 0.5,
        hum: hum_from(norm),
        cleanup_db: plain(norm, P_CLEAN).round(),
    }
}

pub fn param_text(norm: &[f32; N_PARAMS], i: usize) -> String {
    if i >= N_PARAMS {
        return String::new();
    }
    let v = plain(norm, i);
    match i {
        0 if v.round() >= 100. => "Unlimited".into(),
        0 | 2 | 3 | 4 => format!("{:.0}", v.round()),
        1 if v < 0.0005 => "Off".into(),
        1 => format!("{:.3}", v),
        5 => format!("{:+.1}", (v * 2.).round() / 2.),
        P_MODEL => model_from(norm).name().into(),
        P_HUM => hum_from(norm).name().into(),
        P_LEARN => if norm[P_LEARN] >= 0.5 { "Learning" } else { "Off" }.into(),
        P_SUB if v < 2.5 => "Off".into(),
        P_SUB => format!("{:.0}", (v / 5.).round() * 5.),
        P_CLEAN if v.round() < 1. => "Off".into(),
        P_CLEAN => format!("{:.0}", v.round()),
        _ => format!("{v:.2}"),
    }
}
