"""Measure mains hum left in files: power at 60 Hz and its harmonics (up to
1 kHz) vs. total, and how much of everything else changed.

python hum_level.py file1.wav [file2.wav ...]
"""
import sys
import wave

import numpy as np


def read(p):
    with wave.open(p) as w:
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float64) / 32768


for p in sys.argv[1:]:
    x = read(p)[48000:]  # skip the first second (model loading / filter settling)
    S = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
    f = np.fft.rfftfreq(len(x), 1 / 48000)
    hum = np.zeros_like(f, bool)
    for k in range(1, 17):
        hum |= np.abs(f - 60 * k) < 1.5
    hum &= f < 1000
    print(f"{p:34s} hum {10*np.log10(S[hum].sum()/len(x)+1e-20):6.1f} dB   "
          f"rest {10*np.log10(S[~hum].sum()/len(x)+1e-20):6.1f} dB")
