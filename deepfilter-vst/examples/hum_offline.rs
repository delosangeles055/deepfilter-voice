//! Run only the hum remover (old notch version or new learned-subtraction
//! version) over a 48 kHz WAV, in 480-sample blocks like the plugin.
//!
//! cargo run --release --example hum_offline -- in.wav out.wav [old|new] [50|60]

use deepfilter_vst::prefilter::{Hum, HumMode, HumNotch};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut r = hound::WavReader::open(&a[1]).expect("open input");
    let spec = r.spec();
    assert_eq!(spec.sample_rate, 48_000);
    let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
    let mut x: Vec<f32> = r.samples::<i32>().map(|s| s.unwrap() as f32 / max).collect();
    let mode = if a.get(4).map(|s| s.as_str()) == Some("50") { HumMode::Hz50 } else { HumMode::Hz60 };
    let old = a.get(3).map(|s| s.as_str()) == Some("old");
    let (mut n, mut h) = (HumNotch::new(), Hum::new());
    for (i, blk) in x.chunks_mut(480).enumerate() {
        if old { n.process(blk, mode, 48_000.) } else { h.process_hop(blk, mode) }
        if !old && std::env::var_os("HUM_DEBUG").is_some() && i % 50 == 0 {
            eprintln!("{:5.2} s  {}", i as f32 / 100., h.debug());
        }
    }
    let mut w = hound::WavWriter::create(&a[2], hound::WavSpec {
        channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
    }).unwrap();
    for v in x {
        w.write_sample((v.clamp(-1., 1.) * 32767.) as i16).unwrap();
    }
    w.finalize().unwrap();
}
