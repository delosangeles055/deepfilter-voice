"""Build test clips from the clean speech sample:
  hum.wav        clean speech + 60 Hz mains hum with harmonics (-30 dBFS)
  hiss_only.wav  4 s of steady hiss (for Noise Learn)
  hiss.wav       clean speech + the same kind of hiss (-40 dBFS)
"""
import sys
import wave

import numpy as np

SR = 48000
rng = np.random.default_rng(1)


def read(p):
    with wave.open(p) as w:
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float64) / 32768


def write(p, x):
    with wave.open(p, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(SR)
        w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())


def hiss(n):
    # Coloured hiss like a cheap preamp: white noise tilted up towards highs.
    w = rng.standard_normal(n)
    spec = np.fft.rfft(w)
    f = np.fft.rfftfreq(n, 1 / SR)
    spec *= np.sqrt(np.clip(f / 4000, 0.15, 3))
    x = np.fft.irfft(spec, n)
    return x / np.sqrt((x ** 2).mean())


clean = read(sys.argv[1])
t = np.arange(len(clean)) / SR
hum = sum(a * np.sin(2 * np.pi * 60 * k * t + k) for k, a in [(1, 1), (2, .6), (3, .5), (4, .3), (5, .25), (7, .15), (9, .1)])
hum *= 10 ** (-30 / 20) / np.sqrt((hum ** 2).mean())
write("hum.wav", clean + hum)
write("hum_only.wav", hum)
level = 10 ** (-40 / 20)
write("hiss_only.wav", hiss(4 * SR) * level)
write("hiss.wav", clean + hiss(len(clean)) * level)
print("made hum.wav, hum_only.wav, hiss_only.wav, hiss.wav")
