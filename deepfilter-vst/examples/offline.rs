//! Offline test: run a 48 kHz WAV through the same engine the plugin uses, with
//! varying block sizes like a real audio host, and report speed.
//!
//! cargo run --release --example offline -- in.wav out.wav

use std::time::Instant;

use deepfilter_vst::engine::{Engine, Model, Settings};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (inp, outp) = (&args[1], &args[2]);
    let mut reader = hound::WavReader::open(inp).expect("open input");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 48_000, "input must be 48 kHz");
    let ch = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.unwrap() as f32 / max).collect()
        }
    };
    let mono: Vec<f32> = samples.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();

    // Optional: model (quality|ll), then min/max-erb/max-df thresholds and attenuation limit.
    let model = match args.get(3).map(|s| s.as_str()) {
        Some("ll") => Model::LowLatency,
        _ => Model::Quality,
    };
    let mut s = Settings::default();
    let num = |i: usize| args.get(i).and_then(|v| v.parse::<f32>().ok());
    if let Some(v) = num(4) { s.min_db_thresh = v; }
    if let Some(v) = num(5) { s.max_db_erb_thresh = v; }
    if let Some(v) = num(6) { s.max_db_df_thresh = v; }
    if let Some(v) = num(7) { s.atten_lim_db = v; }

    let t0 = Instant::now();
    let mut e = Engine::new(model).expect("engine");
    println!("{} model, thresholds {}/{}/{}, atten {}: load {:.0} ms, latency {} samples ({:.1} ms)",
        model.name(), s.min_db_thresh, s.max_db_erb_thresh, s.max_db_df_thresh, s.atten_lim_db,
        t0.elapsed().as_secs_f64() * 1e3, e.latency, e.latency as f64 / 48.);

    let mut out = vec![0f32; mono.len()];
    // Odd block sizes on purpose: Equalizer APO / WASAPI rarely uses 480.
    let blocks = [441usize, 512, 128, 1024, 480, 333];
    let (mut pos, mut bi) = (0, 0);
    let t1 = Instant::now();
    let mut worst = 0f64;
    while pos < mono.len() {
        let n = blocks[bi % blocks.len()].min(mono.len() - pos);
        let tb = Instant::now();
        e.process(&mono[pos..pos + n], &mut out[pos..pos + n], &s, None).expect("process");
        let rt = tb.elapsed().as_secs_f64() / (n as f64 / 48_000.);
        if pos > 48_000 { worst = worst.max(rt); }
        pos += n;
        bi += 1;
    }
    let el = t1.elapsed().as_secs_f64();
    let dur = mono.len() as f64 / 48_000.;
    println!("audio: {:.1} s, processed in {:.2} s, real-time factor {:.3} (CPU per core ~{:.0}%), worst block RTF {:.2}",
        dur, el, el / dur, el / dur * 100., worst);

    // Shift by the reported latency so the result lines up with the input.
    let lat = e.latency;
    let aligned: Vec<f32> = out.iter().skip(lat).copied().chain(std::iter::repeat(0.).take(lat)).collect();
    let mut w = hound::WavWriter::create(outp, hound::WavSpec {
        channels: 1, sample_rate: 48_000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
    }).unwrap();
    for x in aligned { w.write_sample(x).unwrap(); }
    w.finalize().unwrap();
}
