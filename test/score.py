"""Compare cleaned files with the clean reference.

Reports, after aligning each file to the clean speech by cross-correlation:
- SNR vs clean: overall fidelity (higher is better)
- noise left in pauses (lower = quieter pauses)
- LSD speech / LSD word-ends: log-spectral distance to the clean speech in dB,
  over all speech frames and over the last 200 ms before speech stops.
  "Robotic"/warbly tails show up as a high word-end LSD. Lower is better.

python score.py clean.wav out1.wav [out2.wav ...]
"""
import sys
import wave

import numpy as np


def read(path):
    with wave.open(path) as w:
        x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float64) / 32768
        return x.reshape(-1, w.getnchannels()).mean(axis=1)


def align(ref, y, max_lag=4800):
    n = min(len(ref), len(y)) - max_lag
    best = max(range(0, max_lag), key=lambda k: np.dot(ref[:n], y[k:k + n]))
    return y[best:best + n], ref[:n], best


def db(p):
    return 10 * np.log10(max(p, 1e-12))


def spec(x, n=960, hop=480):
    win = np.hanning(n)
    frames = np.lib.stride_tricks.sliding_window_view(x, n)[::hop] * win
    return np.abs(np.fft.rfft(frames, axis=1)) ** 2


clean = read(sys.argv[1])
for path in sys.argv[2:]:
    y, ref, lag = align(clean, read(path))
    g = np.dot(ref, y) / max(np.dot(y, y), 1e-12)
    y = g * y
    err = ref - y
    snr = db((ref ** 2).mean()) - db((err ** 2).mean())

    S_ref, S_y = spec(ref), spec(y)
    e = S_ref.sum(axis=1)
    speech = e > e.max() * 10 ** (-35 / 10)
    # word ends: speech frames within 200 ms (20 hops) before a speech->silence change
    ends = np.zeros_like(speech)
    for t in np.where(speech[:-1] & ~speech[1:])[0]:
        ends[max(0, t - 19):t + 1] = True
    ends &= speech
    floor = S_ref.max() * 1e-7
    lsd_frames = np.sqrt(((10 * np.log10((S_ref + floor) / (S_y + floor))) ** 2).mean(axis=1))
    pause = db((y.reshape(-1)[: len(e) * 480][: (len(y) // 480) * 480].reshape(-1, 480)[: len(e)][~speech] ** 2).mean()) if (~speech).any() else float("nan")
    print(f"{path.split(chr(92))[-1]:34s} delay {lag/48:5.1f} ms | SNR {snr:5.1f} dB | pauses {pause:6.1f} dBFS "
          f"| LSD speech {lsd_frames[speech].mean():5.2f} | LSD word-ends {lsd_frames[ends].mean():5.2f} ({ends.sum()} frames)")
