"""Equalizer APO recreates the plugin on every setting change. Check that the
second instance reuses the first one's model and cleans from its first block.

python reuse_test.py plugin.dll noisy.wav
"""
import ctypes as C
import sys
import time

import numpy as np

from vst_host import AEffect, MASTER, host_cb, read_wav

lib = C.CDLL(sys.argv[1])
entry = C.CFUNCTYPE(C.POINTER(AEffect), MASTER)(("VSTPluginMain", lib))
x, _ = read_wav(sys.argv[2])
N = 480


def run(eff, seg):
    e = eff.contents
    ins = [(C.c_float * N)() for _ in range(2)]
    outs = [(C.c_float * N)() for _ in range(2)]
    ip = (C.POINTER(C.c_float) * 2)(*[C.cast(b, C.POINTER(C.c_float)) for b in ins])
    op = (C.POINTER(C.c_float) * 2)(*[C.cast(b, C.POINTER(C.c_float)) for b in outs])
    changed = []
    for b in range(len(seg) // N):
        blk = np.ascontiguousarray(seg[b * N:(b + 1) * N], dtype=np.float32)
        for buf in ins:
            C.memmove(buf, blk.ctypes.data, N * 4)
        e.processReplacing(eff, ip, op, N)
        changed.append(not np.allclose(np.frombuffer(outs[0], np.float32), blk, atol=1e-6))
    return changed


def new():
    eff = entry(host_cb)
    d = lambda op, val=0, opt=0.0: eff.contents.dispatcher(eff, op, 0, val, None, opt)
    d(0); d(10, opt=48000.0); d(12, val=1)
    return eff, d

a, da = new(); time.sleep(2); run(a, x[:48000]); da(1)
t = time.perf_counter()
b, db = new(); c = run(b, x[48000:96000]); db(1)
print(f"second instance: first cleaned block = #{c.index(True)} (0 = immediately), set up in {(time.perf_counter()-t)*1e3:.0f} ms")
