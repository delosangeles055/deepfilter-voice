"""Energy per frequency band of each file relative to the first file.
python bands.py reference.wav other.wav [...]
"""
import sys
import wave

import numpy as np


def read(p):
    with wave.open(p) as w:
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float64)[48000:] / 32768


bands = [(60, 150), (150, 300), (300, 600), (600, 1200), (1200, 4000), (4000, 12000)]
ref = None
for p in sys.argv[1:]:
    x = read(p)
    S = np.abs(np.fft.rfft(x)) ** 2
    f = np.fft.rfftfreq(len(x), 1 / 48000)
    e = np.array([S[(f >= lo) & (f < hi)].sum() for lo, hi in bands])
    if ref is None:
        ref = e
    print(f"{p:28s} " + "  ".join(f"{lo}-{hi}:{10*np.log10(v/r):+5.1f}" for (lo, hi), v, r in zip(bands, e, ref)))
