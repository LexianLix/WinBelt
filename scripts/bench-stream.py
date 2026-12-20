"""Windows release benchmark. Python 3.10+, no third-party packages required."""
import argparse
import ctypes as ct
import json
import statistics
import subprocess
import time
from pathlib import Path

MIB = 1024**2


class Counters(ct.Structure):
    _fields_ = [("cb", ct.c_ulong), ("faults", ct.c_ulong),
                ("peak_working_set", ct.c_size_t), ("other", ct.c_size_t * 7)]


def run(exe, script, args=()):
    start = time.perf_counter()
    with subprocess.Popen([exe, "exec", "--timeout", "30000", *args, script],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        first = proc.stdout.readline()
        latency = time.perf_counter() - start
        rest, err = proc.communicate(timeout=35)
        elapsed = time.perf_counter() - start
        if proc.returncode:
            raise RuntimeError((proc.returncode, first, err))
        # Query the retained Windows process handle, not a sampled memory maximum.
        counters = Counters()
        counters.cb = ct.sizeof(counters)
        if not ct.windll.psapi.GetProcessMemoryInfo(
                ct.c_void_p(int(proc._handle)), ct.byref(counters), counters.cb):
            raise ct.WinError()
        return first + rest, latency * 1000, elapsed, counters.peak_working_set / MIB


def payload(size):
    return ('python -c "import sys;'
            f'[sys.stdout.buffer.write(b\'x\'*65536) for _ in range({size * 16})]"')


def measure(exe, runs, sizes, baseline):
    print(subprocess.check_output([exe, "--version"], text=True).strip())
    for size in sizes:
        samples = []
        for _ in range(runs + 1):
            out, _, seconds, peak = run(exe, payload(size) + " | wc -c")
            if int(out) != size * MIB:
                raise RuntimeError(f"wrong byte count: {out!r}")
            samples.append((size / seconds, peak))
        rates, peaks = zip(*samples[1:])
        print(f"{size} MiB | median {statistics.median(rates):.1f} MiB/s"
              f" | peak parent working set {max(peaks):.2f} MiB")
    delays = []
    for _ in range(runs + 1):
        out, first, _, _ = run(exe,
            """python -u -c "import time;print('first');time.sleep(.5);print('last')" | cat""")
        if out.splitlines() != [b"first", b"last"]:
            raise RuntimeError(f"bad pipeline output: {out!r}")
        delays.append(first)
    print(f"First line, 500 ms producer pause | median {statistics.median(delays[1:]):.1f} ms")
    if not baseline:
        peaks = []
        for _ in range(runs + 1):
            out, _, _, peak = run(exe, payload(max(sizes)),
                                  ["--json", "--max-output-bytes", "65536"])
            result = json.loads(out)
            if not result["output_truncated"] or result["stdout"] != "x" * 65536:
                raise RuntimeError("incorrect truncation")
            peaks.append(peak)
        print(f"{max(sizes)} MiB -> 64 KiB capture | peak parent working set {max(peaks[1:]):.2f} MiB")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/winbelt.exe"))
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--sizes", type=int, nargs="+", default=[8, 64])
    opt = parser.parse_args()
    if min(opt.runs, *opt.sizes) < 1:
        parser.error("runs and sizes must be positive")
    if opt.baseline:
        measure(opt.baseline.resolve(), opt.runs, opt.sizes, True)
    measure(opt.exe.resolve(), opt.runs, opt.sizes, False)
