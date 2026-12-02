# DeepFilter Voice

A **VST2 noise-suppression plugin for Windows** that runs
[DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet), a modern
neural speech enhancer, on a live microphone. It is made for
[Equalizer APO](https://sourceforge.net/projects/equalizerapo/), which only
hosts VST2 plugins, but works in any 64-bit VST2 host.

It started as an upgrade over
[werman/noise-suppression-for-voice](https://github.com/werman/noise-suppression-for-voice)
(RNNoise). That plugin is light, but its voice can sound robotic, and
DeepFilterNet has no Windows VST2 build of its own.

![Settings panel](docs/settings-panel.png)

## Features

- **DeepFilterNet3 noise suppression**, two models:
  - **Quality** (default): looks 20 ms ahead, cleaner word endings, 40 ms delay.
  - **Low latency**: no lookahead, 20 ms delay.
- **Hum Remover** (Off / 50 Hz / 60 Hz) for ground-loop buzz. It learns the
  mains hum and its harmonics during quiet moments and subtracts a copy, so the
  voice is not filtered: no bass loss, no ringing. It follows small
  mains-frequency drift on its own.
- **Noise Learn + Noise Subtract**: spectral subtraction against a learned noise
  profile, like ReaFIR's Subtract mode. The profile is saved, so it survives
  Equalizer APO recreating the plugin and Windows restarts.
- **Pause Cleanup**: a gentle expander after DeepFilterNet that pushes the
  faint leftover (keyboard, mouse, room) between sentences further down. Its
  threshold follows your own speech level, and it holds open after speech so
  soft word endings aren't clipped. No added delay.
- **Settings window** with one slider per setting, which Equalizer APO's "Open
  panel" button opens.
- **Made to survive real hosts**:
  - Works with any block size.
  - Calls after the plugin is closed are ignored instead of crashing.
  - A Rust panic can never reach the host.
  - If the sample rate isn't 48 kHz, audio passes through unchanged.
- **No gap after settings changes.** Equalizer APO rebuilds the plugin every
  time a setting changes. The loaded model is reused, so cleaning carries on.
- **Mono processing**: input channels are averaged and cleaned once, then
  written to every output. USB mics show up as two identical channels, so this
  halves the CPU cost.
- A short log of what the host does, for troubleshooting.

## Measured results

10 ms buffers, DeepFilterNet's 0 dB SNR test clip, on the author's PC:

| | Delay | CPU (one core) | SNR vs clean | Noise in pauses |
|---|---|---|---|---|
| RNNoise (werman) | 30 ms | ~2% | 15.1 dB | −64.3 dBFS |
| **DeepFilter Voice, Quality** | 40 ms | ~16% | **20.1 dB** | **−64.6 dBFS** |
| DeepFilter Voice, Low latency | 20 ms | ~35% | 18.9 dB | −61.7 dBFS |

Hum Remover on speech with an added 60 Hz hum (harmonics to 1 kHz) leaves
about −27 dB of the hum in pauses and −29 dB while talking. It changes clean
speech by less than −55 dB, which is inaudible.

## Requirements

- Windows 10/11, 64-bit. A reasonably recent CPU: the numbers above are from a
  modern desktop, and older CPUs will use more of a core.
- A microphone set to **48 000 Hz**: Sound settings → Recording → Properties →
  Advanced. At other rates the plugin passes audio through unchanged.
- A VST2 host. For a system-wide microphone filter that is Equalizer APO.

## Using it with Equalizer APO

1. Build the DLL (see [Building](#building)), or download it from Releases if
   one is published.
2. Open the Equalizer APO **Configuration Editor**, choose your microphone as the
   device, then **+ → Plugins → VST plugin** and pick `DeepFilterVoice.dll`.
   Put an **80 Hz high-pass filter** above it: add a filter, set its type to
   high pass and its frequency to 80 Hz. In a config file that's the line
   `Filter: ON HP Fc 80 Hz`. See below for why.
3. Turn off any other noise suppressor on the same device.
4. Restart the audio engine so it loads the plugin: run
   `Restart-Service audiosrv -Force` in an admin PowerShell, or reboot.
5. Use **Open panel** to change settings.

For about 1 second after the audio starts, or after switching **Model**, your
mic passes through uncleaned while the model loads.

### Why the 80 Hz high-pass helps

Keyboard and mouse taps shake the desk, and the mic picks that up as a low
thump under 80 Hz. To DeepFilterNet that thump looks enough like a voice that
some of the tap gets through. A high-pass in front removes the thump, so the
network and Pause Cleanup treat the tap as noise. Voices have almost nothing
that low, so you won't hear a difference in your voice.

On a recording of typing and mouse clicks between sentences (Quality model,
Post Filter 0.02, Pause Cleanup 24 dB):

| | Without high-pass | With 80 Hz high-pass |
|---|---|---|
| Typing in pauses, average | −84.5 dBFS | −111 dBFS |
| Loudest tap in a pause | −64 dBFS | −87 dBFS |
| Speech level | | about 0.5 dB lower |

The order matters: the high-pass has to come **before** the plugin. A
high-pass after it doesn't help with taps.

Taps made *while you talk* are harder. DeepFilter Voice reduces them, but you
can still hear some. A mic closer to your mouth, pointed away from the
keyboard, or a desk mat helps more than any setting.

### Settings

| Setting | What it does | Default |
|---|---|---|
| Attenuation Limit | Maximum noise reduction. 18–30 dB keeps a bit of room tone and sounds more natural. | Unlimited |
| Post Filter | Extra suppression of leftover noise. Try 0.01–0.02. | Off |
| Min Proc Thresh | Frames whose estimated SNR is below this are muted. Keep it low so word endings aren't cut. | −15 dB |
| Max ERB / DF Thresh | Above these SNRs DeepFilterNet skips work to save CPU. Lower values bring back on/off switching glitches. | 35 / 35 dB |
| Output Gain | −12 to +12 dB. | 0 dB |
| Model | Quality (40 ms) or Low latency (20 ms). | Quality |
| Hum Remover | Off / 50 Hz / 60 Hz. Leave ~1 s of quiet after switching it on so it can lock on. | Off |
| Noise Learn | Switch on, stay quiet 3–5 s, switch off. Shows how much noise was learned. | Off |
| Noise Subtract | Strength of the learned-noise subtraction. DeepFilterNet already removes steady hiss, so use 10–30% only if hiss is still audible. Adds 10 ms of delay while on. | Off |
| Pause Cleanup | Maximum extra cut (dB) for leftover noise between sentences, such as typing. 18–24 dB is a good start. Speech is left alone: the threshold sits 25 dB under your speech level and holds open 150 ms after you speak. | Off |

### Troubleshooting

- Log written by the Equalizer APO editor: `%TEMP%\DeepFilterVoice.log`.
- Log written by the audio engine:
  `C:\Windows\ServiceProfiles\LocalService\AppData\Local\Temp\DeepFilterVoice.log`.
- `sample rate … is not 48000` in the log means the mic must be set to 48 kHz.
- The learned noise profile is stored in `C:\ProgramData\DeepFilterVoice\`.

## Building

This builds with Rust's **GNU** toolchain plus
[llvm-mingw](https://github.com/mstorsjo/llvm-mingw), so you don't need the
Visual Studio C++ tools.

```powershell
git clone --recurse-submodules https://github.com/delosangeles055/deepfilter-voice.git
cd deepfilter-voice
```

1. Install Rust with the GNU host
   ([rustup-init.exe](https://rustup.rs) → `--default-host x86_64-pc-windows-gnu`),
   then add the LLVM tools:
   ```powershell
   rustup component add llvm-tools
   ```
   You can also keep Rust inside the project folder: set `RUSTUP_HOME` and
   `CARGO_HOME` to `rust\rustup` and `rust\cargo` before installing.
   `build.ps1` picks that up automatically.
2. Unzip the latest `llvm-mingw-*-ucrt-x86_64.zip` from
   [llvm-mingw releases](https://github.com/mstorsjo/llvm-mingw/releases) into
   `tools\`.
3. Build:
   ```powershell
   powershell -ExecutionPolicy Bypass -File build.ps1
   ```
   The result is `dist\DeepFilterVoice.dll`. A fat-LTO release build takes about
   5 minutes.

`build.ps1` works around two toolchain issues:

- Rust's bundled GNU `dlltool` can't run without an assembler. The script uses
  LLVM's `llvm-ar` under the name `dlltool.exe` instead.
- llvm-mingw is only used as the C compiler, for tract's assembly kernels.
  Linking stays with Rust's own bundled linker.

DeepFilterNet is a git submodule pinned to the commit this was built and tested
against. Its `Cargo.lock` versions are used as well, because newer `tract`
releases changed their API.

## Testing

The test scripts are in `test/` and need Python 3 with numpy. `vst_host.py` is
a minimal VST2 host written with ctypes. It loads the DLL the same way
Equalizer APO does.

| Script | What it checks |
|---|---|
| `vst_host.py dll in.wav out.wav [block] [p7=1.0 …]` | Runs a WAV through the plugin and reports delay, parameters and CPU per block. |
| `torture.py dll` | Double close, use after close, two instances on two threads, in-place buffers, 44.1 kHz pass-through, null pointers. |
| `editor_test.py dll shot.bmp` | Opens the settings window in a real parent window, moves sliders, checks host automation, takes a screenshot. |
| `reuse_test.py dll noisy.wav` | A recreated instance reuses the loaded model and cleans from its first block. |
| `score.py clean.wav out…` | SNR against clean speech, noise in pauses, and log-spectral distance over speech and word endings. |
| `make_signals.py clean.wav` | Builds hum and hiss test clips from clean speech. |
| `hum_compare.py --make / --score` | Compares the old notch hum remover with the current one: voice change, ringing, and residual hum. |
| `hum_level.py`, `bands.py`, `notch_analysis.py` | Hum level, band levels, and analysis of the notch filters. |

Rust examples (`cargo run --release --example …` through `build.ps1`):
`offline` runs the engine over a WAV with odd block sizes, and `hum_offline`
runs only the hum remover.

## Files

| Path | Contents |
|---|---|
| `deepfilter-vst/src/vst2.rs` | Hand-written VST 2.4 entry point. The AEffect is never freed, every callback is panic-safe, models load in the background and are reused. |
| `deepfilter-vst/src/engine.rs` | Block-size-independent DeepFilterNet wrapper (480-sample hops), Quality/Low-latency models, smooth threshold defaults. |
| `deepfilter-vst/src/prefilter.rs` | Hum remover (gated LMS hum subtraction with drift tracking), spectral subtractor, saved noise profile. |
| `deepfilter-vst/src/editor.rs` | Plain Win32 settings window with trackbars, no GUI framework. |
| `deepfilter-vst/src/lib.rs` | Parameters, ranges and display text. |
| `deepfilter-vst/src/log.rs` | Best-effort log in `%TEMP%`. |
| `deepfilter-vst/examples/` | Offline test tools. |
| `test/` | Python VST2 host and test scripts. |
| `build.ps1` | Build script, including the toolchain workarounds. |
| `DeepFilterNet/` | Submodule: DeepFilterNet (libDF and models). |

## Known limits

- **VST2 only.** There is no VST3, AU or CLAP build.
- **48 kHz only.** Other sample rates pass through unchanged.
- **CPU.** Much heavier than RNNoise: about 16% (Quality) or 35% (Low latency)
  of one core, against about 2%.
- **Delay.** 40 ms (Quality) or 20 ms (Low latency). Add 10 ms while Noise
  Subtract or Noise Learn is on.
- **Model loading.** About 1 s of uncleaned audio at first start and after a
  Model switch.
- **No real-time thread priority.** Processing runs inside the host's audio
  callback. Very small host buffers (under ~5 ms) on slow CPUs can crackle.
- **Hum Remover** only handles hum at the chosen mains frequency and its
  harmonics up to 1 kHz.
- **Noise Subtract** is classic spectral subtraction. On top of DeepFilterNet
  it mainly costs voice clarity, so keep it low.

## Credits

- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) by Hendrik
  Schröter et al. (MIT / Apache-2.0): the neural network, models and `libDF`
  runtime that do the actual noise suppression. The built DLL embeds their
  DeepFilterNet3 models.
- [tract](https://github.com/sonos/tract) by Sonos (MIT / Apache-2.0): ONNX
  inference engine used by libDF.
- [werman/noise-suppression-for-voice](https://github.com/werman/noise-suppression-for-voice)
  by werman: the RNNoise plugin this set out to improve on. It was used for the
  comparisons, and its issues on latency reporting (#178, #221, #235) informed
  the design. No code was copied.
- [Equalizer APO](https://sourceforge.net/projects/equalizerapo/) by Jonas
  Thedering: the target host.
- [vst-rs](https://github.com/RustAudio/vst-rs) (RustAudio): used for the first
  prototype. Its effClose handling crashed under Equalizer APO, which led to
  the hand-written VST2 layer.
- [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) by Martin Storsjö: the C
  toolchain used for the build.
- [realfft](https://github.com/HEnquist/realfft) /
  [rustfft](https://github.com/ejmahler/RustFFT) and
  [ndarray](https://github.com/rust-ndarray/ndarray): FFT and array libraries.
- [Audio EQ Cookbook](https://www.w3.org/TR/audio-eq-cookbook/) by Robert
  Bristow-Johnson: biquad formulas. Bernard Widrow et al., *Adaptive Noise
  Cancelling* (Proc. IEEE, 1975): the LMS hum canceller principle.
- ReaFIR's Subtract mode ([Cockos ReaPlugs](https://www.reaper.fm/reaplugs/)):
  inspiration for Noise Learn + Noise Subtract.
- Test audio: the sample clips shipped in DeepFilterNet's `assets/` (from
  freesound.org).
- Built with [Claude Code](https://claude.com/claude-code) (Anthropic's Claude).
  Tested live in Equalizer APO by
  [@delosangeles055](https://github.com/delosangeles055), who reported every
  crash and the robotic tails and hum-remover coloring that shaped the current
  design.

## License

MIT, see [LICENSE](LICENSE). DeepFilterNet (submodule, and the models embedded
in a built DLL) is MIT / Apache-2.0, and its license terms apply to those parts.
