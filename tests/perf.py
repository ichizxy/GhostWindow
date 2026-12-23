"""Opt-in Windows x64 release benchmark. Never switches desktops or injects input."""
import ctypes as c
from ctypes import wintypes as w
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess as sp
import sys
import threading
import time
import traceback
import uuid

if not __debug__ or c.sizeof(c.c_void_p) != 8:
    raise RuntimeError("run with 64-bit Python, assertions enabled")
u, k = c.windll.user32, c.windll.kernel32
ptr = c.c_void_p
clock = time.perf_counter
u.CreateDesktopW.restype = k.OpenProcess.restype = ptr
u.GetThreadDesktop.restype = ptr
u.GetPropW.restype = u.DefWindowProcW.restype = c.c_ssize_t
u.SetWindowLongPtrW.restype = c.c_ssize_t
u.DefWindowProcW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM)
ROOT = Path(__file__).resolve().parents[1]


def isolated(exe, seconds, pairs):
    name = "A2Bench" + uuid.uuid4().hex
    folder = ROOT / "target" / name
    (folder / "release").mkdir(parents=True)
    shutil.copyfile(exe, folder / "release/GhostA2.exe")
    print(folder, flush=True)
    desktop = u.CreateDesktopW(name, None, None, 0, 0x1ff, None)
    assert desktop
    # STARTUPINFOW through lpDesktop, followed by the remaining fields.
    class Startup(c.Structure):
        _fields_ = [("cb", w.DWORD), ("reserved", ptr), ("desktop", w.LPWSTR),
                    ("rest", c.c_byte * 80)]

    class Process(c.Structure):
        _fields_ = [("proc", ptr), ("thread", ptr), ("pid", w.DWORD), ("tid", w.DWORD)]

    info, pi = Startup(104, None, name), Process()
    args = [sys.executable, str(Path(__file__).resolve()), "--worker", name, seconds, pairs]
    try:
        assert k.CreateProcessW(None, c.create_unicode_buffer(sp.list2cmdline(args)),
                                None, None, False, 0x08000000, None, str(folder),
                                c.byref(info), c.byref(pi))
        k.CloseHandle(ptr(pi.thread))
        assert k.WaitForSingleObject(ptr(pi.proc), -1) == 0
        k.CloseHandle(ptr(pi.proc))
    finally:
        u.CloseDesktop(ptr(desktop))
    if (folder / "failure.txt").exists():
        raise RuntimeError((folder / "failure.txt").read_text(encoding="utf8"))
    print((folder / "result.json").read_text())


def wait(test, timeout=8):
    end = clock() + timeout
    while clock() < end:
        if result := test():
            return result
        time.sleep(.002)
    raise TimeoutError(test)


def fixture():
    # Timestamp the actual visibility transition in our own source window's procedure.
    @c.WINFUNCTYPE(c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
    def proc(hwnd, msg, a, b):
        if msg == 0x46 and slow_show.is_set() and w.DWORD.from_address(b + 32).value & 0x40:
            entering_show.set()
            time.sleep(.120)
        if msg == 0x47:  # WM_WINDOWPOSCHANGED
            flags = w.DWORD.from_address(b + 32).value
            if flags & 0xc0:
                transitions[bool(u.IsWindowVisible(hwnd))] = clock()
        if msg == 2:
            u.PostQuitMessage(0)
        return u.DefWindowProcW(hwnd, msg, a, b)

    h = u.CreateWindowExW(0, "Static", "A2 Test", 0x10cf0000, 60, 60, 720, 480,
                          None, None, None, None)
    assert h and u.SetWindowLongPtrW(h, -4, proc)
    handles.append(h)
    msg = w.MSG()
    while u.GetMessageW(c.byref(msg), None, 0, 0) > 0:
        u.TranslateMessage(c.byref(msg))
        u.DispatchMessageW(c.byref(msg))


def counters(handle):
    # PROCESS_MEMORY_COUNTERS_EX (x64), PrivateUsage and WorkingSetSize.
    m = (c.c_uint64 * 10)()
    assert k.K32GetProcessMemoryInfo(handle, m, c.sizeof(m))
    a, b, kernel, user, cycles = [c.c_uint64() for _ in range(5)]
    assert k.GetProcessTimes(handle, c.byref(a), c.byref(b), c.byref(kernel), c.byref(user))
    assert k.QueryProcessCycleTime(handle, c.byref(cycles))
    return [kernel.value + user.value, cycles.value, m[9], m[2]]


def sample(processes, seconds, workload=None):
    def total():
        return list(map(sum, zip(*(counters(h) for h in processes))))
    time.sleep(.6)
    before = total()
    start = clock()
    if workload:
        workload()
    else:
        time.sleep(seconds)
    after = total()
    elapsed = clock() - start
    return dict(seconds=elapsed, cpuMs=(after[0]-before[0])/10000,
                cyclesPerSec=round((after[1]-before[1])/elapsed),
                privateKiB=after[2]//1024, workingSetKiB=after[3]//1024)


exe = Path("release/GhostA2.exe").absolute()
runtime = Path("runtime/A2")
lease = runtime / "lease.json"
handles, transitions = [], {}
slow_show, entering_show = threading.Event(), threading.Event()


def cli(*args):
    r = sp.run([exe, *args], capture_output=True, timeout=10)
    assert r.returncode == 0, r.stdout
    return json.loads(r.stdout)


@contextmanager
def session(crop=False, crash=False):
    h = handles[0]
    assert not lease.exists() and u.IsWindowVisible(h)
    args = ["--attach" if crop else "--whole", str(os.getpid()), str(h)]
    if crop:
        args += ["60", "60", "320", "180", "--assume-rect"]
    start = clock()
    p = sp.Popen([exe, *args], stdout=sp.PIPE)
    guard = bar = None
    try:
        def ready():
            if p.poll() is not None:
                raise RuntimeError(p.stdout.read())
            token = u.GetPropW(h, "GhostA2_151005_Lease")
            path = runtime / f"{token}.bar"
            if token and path.exists():
                hwnd = int.from_bytes(path.read_bytes(), "little")
                owner = w.DWORD()
                u.GetWindowThreadProcessId(hwnd, c.byref(owner))
                if owner.value == p.pid and u.IsWindowVisible(hwnd):
                    return hwnd, token
        bar, token = wait(ready)
        startup = (clock()-start)*1000
        pid, born = map(int, (runtime / "guard.txt").read_text().split())
        guard = ptr(k.OpenProcess(0x101410, 0, pid))
        birth, tmp = c.c_int64(), c.c_int64()
        assert guard and k.GetProcessTimes(guard, c.byref(birth), *([c.byref(tmp)]*3))
        assert birth.value == born

        def send(cmd, value):
            reply = c.c_size_t()
            t = clock()
            assert u.SendMessageTimeoutW(bar, 0x8420+cmd, token, value, 34, 5000, c.byref(reply))
            assert reply.value == 1 or (cmd == 7 and reply.value > 0), (cmd, value, reply.value)
            return (clock()-t)*1000
        send.bar = bar
        yield send, [ptr(int(p._handle)), guard], startup
    finally:
        if p.poll() is None:
            if crash:
                p.kill()  # Only this child, recovery is performed by its own guard.
            elif bar:
                assert u.PostMessageW(bar, 16, 0, 0)
            else:
                p.kill()
        code = p.wait(12)
        if guard:
            assert k.WaitForSingleObject(guard, 10000) == 0
            k.CloseHandle(guard)
        assert crash or code == 0, p.stdout.read()
        assert not lease.exists() and u.IsWindowVisible(h)
        assert not u.GetPropW(h, "GhostA2_151005_Lease")
        assert u.GetWindowRgnBox(h, c.byref(w.RECT())) == original


def workload(pairs, brief):
    """Fixed rate CPU load and a deliberately slow source, no physical input."""
    data = dict(queryDuringShow=[], buttonShow=[], buttonHide=[])
    h = handles[0]
    cli("--settings", "mode=hold", "hold=Alt", "holdMs=0")
    with session() as (send, procs, _):
        send(3, 1)
        if brief:
            full = cli("--status")
            for key in ("settings", "activeKeys", "tray"):
                del full[key]
            assert cli("--status", "--brief") == full

        def run():
            start = clock()
            for i in range(pairs):
                send(3, 0)
                assert not u.IsWindowVisible(h)
                send(3, 1)
                assert u.IsWindowVisible(h)
                time.sleep(max(0, start+(i+1)*.05-clock()))
        data["active"] = sample(procs, None, run)
        for _ in range(30):
            for show, key in [(False, "buttonHide"), (True, "buttonShow")]:
                transitions.clear()
                start = clock()
                assert u.PostMessageW(send.bar, 0x111, 14, 0)  # toolbar toggle
                data[key].append((wait(lambda: transitions.get(show))-start)*1000)
                wait(lambda: (runtime / f"{u.GetPropW(h, 'GhostA2_151005_Lease')}.visibility").exists() != show)
                assert bool(u.IsWindowVisible(h)) == show
        slow_show.set()
        for _ in range(16):
            send(3, 0)
            entering_show.clear()
            assert u.PostMessageW(send.bar, 0x111, 14, 0)
            assert entering_show.wait(2)
            data["queryDuringShow"].append(send(7, 0))  # cached hotkey lookup
            wait(lambda: u.IsWindowVisible(h))
            wait(lambda: not (runtime / f"{u.GetPropW(h, 'GhostA2_151005_Lease')}.visibility").exists())
        slow_show.clear()
        # External reveal: the controller must retire its own recovery marker.
        send(3, 0)
        assert u.ShowWindowAsync(h, 8)
        wait(lambda: not cli("--status")["hidden"])
        wait(lambda: not list(runtime.glob("*.visibility")))
        send(4, 1)
        assert cli("--status")["top"]
    assert not u.GetWindowLongW(h, -20) & 8
    save(data)


def benchmark(seconds, pairs):
    h = handles[0]
    data = dict(start=[], show=[], hide=[], showEvent=[], hideEvent=[], move=[],
                cropShow=[], cropHide=[], status=[])
    cli("--settings", "mode=hold", "hold=Alt", "holdMs=0")
    with session() as (send, procs, startup):
        data["start"].append(startup)
        send(6, 0)
        s = cli("--status")
        assert not s["toolbar"] and s["hidden"] and s["hold"]
        data["singleKey"] = sample(procs, seconds)
        send(3, 1)
        data["folded"] = sample(procs, seconds)
        send(6, 1)
        data["visible"] = sample(procs, seconds)
        for _ in range(12):
            t = clock()
            s = cli("--status")
            assert s["toolbar"] and not s["hidden"] and s["pid"] == os.getpid()
            data["status"].append((clock()-t)*1000)
        for i in range(120):
            data["move"].append(send(5, (90 << 16) | (90+i)))
        rect = w.RECT()
        assert u.GetWindowRect(h, c.byref(rect)) and (rect.left, rect.top) == (209, 90)
        for _ in range(pairs):
            for show, key in [(False, "hide"), (True, "show")]:
                transitions.clear()
                start = clock()
                data[key].append(send(3, int(show)))
                assert bool(u.IsWindowVisible(h)) == show
                data[key+"Event"].append((wait(lambda: transitions.get(show))-start)*1000)
        send(1, 1)
        data["hover"] = sample(procs, seconds)
    with session(crop=True) as (send, _, _):
        for _ in range(pairs):
            for show, key in [(False, "cropHide"), (True, "cropShow")]:
                data[key].append(send(3, int(show)))
                assert u.GetWindowRgnBox(h, c.byref(w.RECT())) == (2 if show else 1)
    for crop in [False, True, False, True]:
        with session(crop, crash=True) as (send, _, startup):
            if not crop:
                data["start"].append(startup)
            send(3, 0)
            assert (u.GetWindowRgnBox(h, c.byref(w.RECT())) == 1 if crop
                    else not u.IsWindowVisible(h))
    save(data)


def save(data):
    Path("raw.json").write_text(json.dumps(data))
    for key, values in data.items():
        if isinstance(values, list):
            values.sort()
            data[key] = dict(count=len(values), medianMs=round(median(values), 3),
                             p95Ms=round(values[(95*len(values)-1)//100], 3))
    Path("result.json").write_text(json.dumps(data, indent=2))


if __name__ == "__main__":
    if sys.argv[1] != "--worker":
        isolated(Path(sys.argv[1]).resolve(), *sys.argv[2:])
    else:
        try:
            buf = c.create_unicode_buffer(128)
            desk = ptr(u.GetThreadDesktop(k.GetCurrentThreadId()))
            assert u.GetUserObjectInformationW(desk, 2, buf, c.sizeof(buf), None)
            assert buf.value == sys.argv[2] and Path.cwd().name == buf.value
            assert u.SetProcessDpiAwarenessContext(ptr(-4))
            mode = sys.argv[3]
            assert (mode in ("active", "active-brief") or float(mode) > 0) and int(sys.argv[4]) > 0
            thread = threading.Thread(target=fixture, daemon=True)
            thread.start()
            wait(lambda: handles)
            original = u.GetWindowRgnBox(handles[0], c.byref(w.RECT()))
            if mode in ("active", "active-brief"):
                workload(int(sys.argv[4]), mode == "active-brief")
            else:
                benchmark(float(mode), int(sys.argv[4]))
        except BaseException:
            Path("failure.txt").write_text(traceback.format_exc(), encoding="utf8")
        finally:
            if handles:
                u.PostMessageW(handles[0], 16, 0, 0)
                thread.join(2)
