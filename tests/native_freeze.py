"""Opt-in Win11 x64 native freeze. Disposable install, window and non-input desktop only."""
import json
import mmap
from pathlib import Path
import subprocess as sp
import sys
import threading
import time
import traceback

sys.dont_write_bytecode = True
import perf as b
from manager import allow_freeze, capture, label, post
from perf import c, cli, k, ptr, u, w, wait


def desktop(name):
    buf = c.create_unicode_buffer(128)
    desk = ptr(u.GetThreadDesktop(k.GetCurrentThreadId()))
    assert u.GetUserObjectInformationW(desk, 2, buf, c.sizeof(buf), None)
    assert buf.value == name == Path.cwd().name and name.startswith("A2Bench")
    assert u.SetProcessDpiAwarenessContext(ptr(-4))


def fixture():
    # Both a UI thread and independent work. No target-side wake mechanism.
    threading.Thread(target=b.fixture, daemon=True).start()
    with mmap.mmap(-1, 8, tagname=Path.cwd().name) as page:
        for i in range(6000):
            page[:] = i.to_bytes(8, "little")
            time.sleep(.01)


def stop_own_worker(status):
    # The PID alone is insufficient. Pin the process, verify the exact creation
    # time, the unique disposable installation and the live generation record.
    record = json.loads((b.runtime / f"freeze.{status['token']}.json").read_bytes())
    assert record["executor"] == status["executor"] and record["phase"] == "paused"
    assert record["grant"]["method"] == "state" and record["pid"] == status["pid"]
    h = ptr(k.OpenProcess(0x101001, 0, record["executor"]))
    assert h
    try:
        birth, tmp = c.c_int64(), c.c_int64()
        assert k.GetProcessTimes(h, c.byref(birth), *([c.byref(tmp)] * 3))
        assert birth.value == record["executor_start"]
        buf, n = c.create_unicode_buffer(32768), w.DWORD(32768)
        assert k.QueryFullProcessImageNameW(h, 0, buf, c.byref(n))
        assert Path(buf.value) == b.exe
        assert k.TerminateProcess(h, 81) and k.WaitForSingleObject(h, 2000) == 0
    finally:
        k.CloseHandle(h)


def review(panel, target, row, page, failure):
    def find_dialog():
        if panel.poll() is not None:
            raise RuntimeError((failure, panel.returncode, panel.stdout.read()))
        return u.FindWindowW("GhostA2RustForm", "冻结模式")
    dialog = wait(find_dialog)
    wait(lambda: u.IsWindowVisible(dialog))
    child = lambda i: u.GetDlgItem(dialog, i)
    assert all(child(i) for i in (220, 221, 232))
    rects = [w.RECT() for _ in range(3)]
    assert all(u.GetWindowRect(child(i), c.byref(r)) for i, r in zip((232, 220, 221), rects))
    assert rects[0].right < rects[1].left and rects[1].right < rects[2].left
    assert u.GetPropW(child(232), "Picked") and str(target.pid) in label(child(225))
    assert not u.IsWindowEnabled(child(223)) and not cli("--freeze-status")
    if not failure:
        capture(dialog, "native")
        # Switching method must invalidate consent before any operation.
        u.SendMessageW(child(98), 0xf5, 0, 0)
        wait(lambda: u.IsWindowEnabled(child(223)))
        for mode in (221, 232):
            post(dialog, mode)
            wait(lambda: u.GetPropW(child(mode), "Picked"))
            assert not u.IsWindowEnabled(child(223)) and not cli("--freeze-status")
    u.SendMessageW(child(98), 0xf5, 0, 0)
    wait(lambda: u.IsWindowEnabled(child(223)))
    post(dialog, 223)
    wait(lambda: not u.IsWindow(dialog))
    status, = cli("--freeze-status")
    assert status["pid"] == target.pid and status["method"] == "state"
    assert status["jobFrozen"] is None and not status["includesChildren"]
    token, hwnd = str(status["token"]), row["hwnd"]

    def paused():
        records = cli("--freeze-status")
        assert records and records[0]["executorAlive"], records
        return records[0] if records[0]["phase"] == "paused" else None

    for _ in range(1 if failure else 2):
        before = page[:]
        wait(lambda: page[:] != before)
        cli("--set", token, "show", "off")
        state = wait(paused)
        assert not u.IsWindowVisible(hwnd)
        still = page[:]
        time.sleep(.55)
        assert page[:] == still and target.poll() is None
        if failure == "worker":
            stop_own_worker(state)
        elif failure == "panel":
            panel.kill()
            panel.wait(3)
        else:
            cli("--set", token, "show", "on")
        wait(lambda: page[:] != still and u.IsWindowVisible(hwnd))
        assert label(hwnd) == "A2 Test" and target.poll() is None
    if not failure:
        assert cli("--release", token)["released"] == int(token)
    wait(lambda: not cli("--freeze-status") and not cli("--sessions"))


def run():
    assert not cli("--freeze-status") and not cli("--sessions")
    panel = None
    with mmap.mmap(-1, 8, tagname=Path.cwd().name) as page:
        target = sp.Popen([sys.executable, "-B", __file__, "--fixture", Path.cwd().name])
        try:
            row, = wait(lambda: cli("--windows", str(target.pid)))
            plan = cli("--freeze", "state", row["id"])
            assert plan["requiresReview"] and not plan["freezeEnabled"]
            assert plan["method"] == "state" and plan["target"]["pid"] == target.pid
            panel = sp.Popen([b.exe])
            bar = wait(lambda: u.FindWindowW("GhostA2RustForm", "Ghost A2"))
            wait(lambda: u.GetPropW(bar, "GhostA2_Add_v1"))
            allow_freeze(bar)
            assert u.PostMessageW(bar, 16, 0, 0)
            assert panel.wait(5) == 0
            for failure in (None, "worker", "panel"):
                panel = sp.Popen([b.exe, "--freeze", "state", row["id"], "--review"], stdout=sp.PIPE, stderr=sp.STDOUT)
                review(panel, target, row, page, failure)
                if panel.poll() is None:
                    bar = wait(lambda: u.FindWindowW("GhostA2RustForm", "Ghost A2"))
                    assert u.PostMessageW(bar, 16, 0, 0)
                    assert panel.wait(5) == 0
            assert cli("--status") == {"pending": False}
            Path("result.json").write_text(json.dumps(dict(normalCycles=2, workerExit=True,
                panelExit=True, originalWindow=True, pending=False)))
        finally:
            if panel and panel.poll() is None:
                panel.kill()
                panel.wait(5)
            if target.poll() is None:
                target.terminate()
                target.wait(5)


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        desktop(sys.argv[2])
        fixture()
    elif sys.argv[1] == "--worker":
        try:
            desktop(sys.argv[2])
            run()
        except BaseException:
            Path("failure.txt").write_text(traceback.format_exc(), encoding="utf8")
    else:
        assert len(sys.argv) == 3 and sys.argv[1] == "--self-test"
        b.__file__ = __file__
        b.isolated(Path(sys.argv[2]).resolve(), "0", "0")
