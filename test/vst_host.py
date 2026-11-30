"""Minimal VST2 host: loads a plugin .dll the way Equalizer APO does, runs a WAV
through processReplacing in fixed-size blocks, and writes the result.

python vst_host.py plugin.dll in.wav out.wav [block_size]
Prints plugin name, parameters, reported latency and timing.
"""
import ctypes as C
import sys
import time
import wave

import numpy as np

intptr = C.c_ssize_t


class AEffect(C.Structure):
    pass


DISPATCH = C.CFUNCTYPE(intptr, C.POINTER(AEffect), C.c_int32, C.c_int32, intptr, C.c_void_p, C.c_float)
PROCESS = C.CFUNCTYPE(None, C.POINTER(AEffect), C.POINTER(C.POINTER(C.c_float)), C.POINTER(C.POINTER(C.c_float)), C.c_int32)
SETPARAM = C.CFUNCTYPE(None, C.POINTER(AEffect), C.c_int32, C.c_float)
GETPARAM = C.CFUNCTYPE(C.c_float, C.POINTER(AEffect), C.c_int32)
AEffect._fields_ = [
    ("magic", C.c_int32), ("dispatcher", DISPATCH), ("process", C.c_void_p),
    ("setParameter", SETPARAM), ("getParameter", GETPARAM),
    ("numPrograms", C.c_int32), ("numParams", C.c_int32), ("numInputs", C.c_int32),
    ("numOutputs", C.c_int32), ("flags", C.c_int32), ("resvd1", intptr), ("resvd2", intptr),
    ("initialDelay", C.c_int32), ("realQualities", C.c_int32), ("offQualities", C.c_int32),
    ("ioRatio", C.c_float), ("object", C.c_void_p), ("user", C.c_void_p),
    ("uniqueID", C.c_int32), ("version", C.c_int32),
    ("processReplacing", PROCESS), ("processDoubleReplacing", C.c_void_p), ("future", C.c_char * 56),
]
MASTER = C.CFUNCTYPE(intptr, C.POINTER(AEffect), C.c_int32, C.c_int32, intptr, C.c_void_p, C.c_float)


@MASTER
def host_cb(eff, opcode, index, value, ptr, opt):
    return 2400 if opcode == 1 else 0  # audioMasterVersion


def read_wav(path):
    with wave.open(path) as w:
        assert w.getsampwidth() == 2, "expects 16-bit wav"
        x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
        return x.reshape(-1, w.getnchannels()).mean(axis=1), w.getframerate()


def write_wav(path, x, sr):
    with wave.open(path, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(sr)
        w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())


def main():
    dll, inp, outp = sys.argv[1:4]
    block = int(sys.argv[4]) if len(sys.argv) > 4 else 480
    # extra args like p7=1.0 set parameter 7 (normalized 0..1) before resume
    params = {int(a[1:a.index("=")]): float(a[a.index("=") + 1:]) for a in sys.argv[5:] if a.startswith("p")}
    lib = C.CDLL(dll)
    entry = C.CFUNCTYPE(C.POINTER(AEffect), MASTER)(("VSTPluginMain", lib))
    t0 = time.perf_counter()
    eff = entry(host_cb)
    e = eff.contents
    assert e.magic == 0x56737450, "not a VST2 plugin"
    d = lambda op, idx=0, val=0, ptr=None, opt=0.0: e.dispatcher(eff, op, idx, val, ptr, opt)
    d(0)                       # effOpen
    d(10, opt=48000.0)         # effSetSampleRate
    d(11, val=block)           # effSetBlockSize
    for i, v in params.items():
        e.setParameter(eff, i, v)
    d(12, val=1)               # effMainsChanged -> resume
    time.sleep(2)              # plugins may load models in the background; a live stream gives them time
    name = C.create_string_buffer(256); d(45, ptr=C.cast(name, C.c_void_p))
    print(f"plugin: {name.value.decode(errors='replace')!r}  in/out: {e.numInputs}/{e.numOutputs}  "
          f"latency: {e.initialDelay} samples  load: {(time.perf_counter()-t0)*1e3:.0f} ms")
    for i in range(e.numParams):
        n = C.create_string_buffer(256); d(8, i, ptr=C.cast(n, C.c_void_p))
        t = C.create_string_buffer(256); d(7, i, ptr=C.cast(t, C.c_void_p))
        print(f"  param {i}: {n.value.decode(errors='replace')} = {t.value.decode(errors='replace')}")

    x, sr = read_wav(inp)
    assert sr == 48000
    nch_in, nch_out = max(e.numInputs, 1), max(e.numOutputs, 1)
    ins = [(C.c_float * block)() for _ in range(nch_in)]
    outs = [(C.c_float * block)() for _ in range(nch_out)]
    in_pp = (C.POINTER(C.c_float) * nch_in)(*[C.cast(b, C.POINTER(C.c_float)) for b in ins])
    out_pp = (C.POINTER(C.c_float) * nch_out)(*[C.cast(b, C.POINTER(C.c_float)) for b in outs])
    n_blocks = len(x) // block
    y = np.zeros(n_blocks * block, dtype=np.float32)
    times = []
    for b in range(n_blocks):
        seg = x[b * block:(b + 1) * block]
        for buf in ins:
            C.memmove(buf, seg.ctypes.data, block * 4)
        t = time.perf_counter()
        e.processReplacing(eff, in_pp, out_pp, block)
        times.append(time.perf_counter() - t)
        y[b * block:(b + 1) * block] = np.frombuffer(outs[0], dtype=np.float32)
    times = np.array(times[100:])  # skip warm-up
    period = block / sr
    print(f"block {block} ({period*1e3:.1f} ms): avg {times.mean()*1e3:.2f} ms, max {times.max()*1e3:.2f} ms, "
          f"CPU ~{times.mean()/period*100:.1f}% of one core, "
          f"blocks over budget: {(times > period).sum()}/{len(times)}")
    d(12, val=0); d(1)         # suspend, effClose
    write_wav(outp, y, sr)


if __name__ == "__main__":
    main()
