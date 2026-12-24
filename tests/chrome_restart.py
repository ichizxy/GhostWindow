"""Opt-in Windows Chrome restart on a new desktop. Never enable freeze."""
from pathlib import Path
import json
import os
import subprocess as sp
import sys
import traceback

import perf as b
from manager import allow_freeze, c, capture, cli, k, label, post, ptr, u, w, wait


def chrome_windows():
    windows = {}

    @c.WINFUNCTYPE(c.c_int, ptr, ptr)
    def inspect(h, _):
        cls = c.create_unicode_buffer(128)
        u.GetClassNameW(h, cls, len(cls))
        if u.IsWindowVisible(h) and cls.value == "Chrome_WidgetWin_1":
            pid = w.DWORD()
            u.GetWindowThreadProcessId(h, c.byref(pid))
            windows[h] = pid.value
        return 1

    u.EnumWindows(inspect, 0)
    return windows


def run():
    name = c.create_unicode_buffer(128)
    desk = ptr(u.GetThreadDesktop(k.GetCurrentThreadId()))
    assert u.GetUserObjectInformationW(desk, 2, name, c.sizeof(name), None)
    assert name.value == sys.argv[2] == Path.cwd().name and name.value.startswith("A2Bench")
    assert u.SetProcessDpiAwarenessContext(ptr(-4)) and not chrome_windows()
    os.environ["TEMP"] = os.environ["TMP"] = str(Path.cwd())
    exe = Path(os.environ["ProgramFiles"]) / "Google/Chrome/Application/chrome.exe"
    profile = Path.cwd() / "Chrome 测试"
    profile.mkdir()
    page = Path.cwd() / "tab.html"
    page.write_text("<title>GhostA2 restart fixture</title>")
    cli("--language", "zh-CN")
    args = [exe, "--user-data-dir=" + str(profile), "--no-first-run",
            "--no-default-browser-check", "--disable-background-mode"]
    original = sp.Popen([*args, page.as_uri()])
    app = None
    try:
        h = wait(lambda: next((h for h, pid in chrome_windows().items()
                               if pid == original.pid and "fixture" in label(h)), None), 15)
        wait(lambda: (profile / "Local State").is_file())
        app = sp.Popen([b.exe], stdout=sp.PIPE)
        panel = wait(lambda: u.FindWindowW("GhostA2RustForm", "Ghost A2"))
        wait(lambda: u.GetPropW(panel, "GhostA2_Add_v1"))
        allow_freeze(panel)

        def preview():
            post(panel, 39)
            d = wait(lambda: u.FindWindowW("GhostA2RustForm", "冻结模式"))
            post(d, 220)
            child = lambda i: u.GetDlgItem(d, i)
            wait(lambda: u.IsWindowVisible(child(230)))
            assert not u.IsWindowVisible(child(223))
            capture(d, "restart")
            assert not label(child(70)), label(child(70))
            assert "PID " + str(original.pid) + " " in label(child(225))
            assert not u.IsWindowVisible(child(98))
            return d, child

        def confirm(d):
            post(d, 230)
            box = wait(lambda: u.FindWindowW("GhostA2RustForm", "确认重启"))
            wait(lambda: u.IsWindowVisible(box))
            assert not u.IsWindowEnabled(d)
            assert str(original.pid) in label(u.GetDlgItem(box, 225))
            assert chrome_windows() == {h: original.pid}
            return box

        d, child = preview()
        box = confirm(d)
        capture(box, "confirm-restart")
        post(box, 2)
        wait(lambda: not u.IsWindow(box) and u.IsWindowEnabled(d))
        post(d, 2)
        wait(lambda: not u.IsWindow(d))
        assert chrome_windows() == {h: original.pid}

        # A new sibling after consent preview must invalidate the close.
        d, child = preview()
        box = confirm(d)
        sp.run([*args, "--new-window", "about:blank"], timeout=10, check=True)
        sibling = wait(lambda: next((x for x, pid in chrome_windows().items()
                                     if x != h and pid == original.pid), None))
        post(box, 231)
        wait(lambda: label(child(70)))
        assert "其他窗口" in label(child(70)) and u.IsWindow(h)
        post(d, 2)
        wait(lambda: not u.IsWindow(d))
        u.PostMessageW(sibling, 16, 0, 0)
        wait(lambda: chrome_windows() == {h: original.pid})

        d, child = preview()
        post(confirm(d), 231)
        wait(lambda: label(child(70)) or u.IsWindowVisible(child(98)), 50)
        capture(d, "reopened")
        assert not label(child(70)), label(child(70))
        pid = int(label(child(225)).split()[1])
        assert original.poll() is not None and pid != original.pid
        wait(lambda: any(p == pid and "fixture" in label(x)
                         for x, p in chrome_windows().items()))
        assert not list(Path.cwd().glob("GhostA2-Chrome-*"))
        assert not u.IsWindowEnabled(child(223)) and not u.SendMessageW(child(98), 0xf0, 0, 0)
        post(d, 2)
        wait(lambda: not u.IsWindow(d))

        def verify_reuse(pid):
            post(panel, 39)
            d = wait(lambda: u.FindWindowW("GhostA2RustForm", "冻结模式"))
            post(d, 220)
            child = lambda i: u.GetDlgItem(d, i)
            wait(lambda: u.IsWindowVisible(child(98)))
            assert not u.IsWindowVisible(child(230))
            assert not u.IsWindowEnabled(child(223)) and not u.SendMessageW(child(98), 0xf0, 0, 0)
            assert "PID " + str(pid) + " " in label(child(225))
            assert set(chrome_windows().values()) == {pid}
            capture(d, "reuse")
            post(d, 2)
            wait(lambda: not u.IsWindow(d))

        verify_reuse(pid)
        u.PostMessageW(panel, 16, 0, 0)
        app.wait(6)
        app = sp.Popen([b.exe], stdout=sp.PIPE)
        panel = wait(lambda: u.FindWindowW("GhostA2RustForm", "Ghost A2"))
        wait(lambda: u.GetPropW(panel, "GhostA2_Add_v1"))
        verify_reuse(pid)

        # Use a different, unmanaged fixture for the restart opt-out.
        previous = pid
        for window in chrome_windows():
            u.PostMessageW(window, 16, 0, 0)
        wait(lambda: not chrome_windows())
        other = sp.Popen([exe, "--user-data-dir=" + str(Path.cwd() / "other"), *args[2:], page.as_uri()])
        wait(lambda: any(p == other.pid and "fixture" in label(x) for x, p in chrome_windows().items()))
        post(panel, 12)

        def settings():
            post(panel, 10)
            s = wait(lambda: u.FindWindowW("GhostA2RustForm", "Ghost A2 · 设置"))
            wait(lambda: u.IsWindowVisible(s))
            return s, u.GetDlgItem(s, 100)

        s, toggle = settings()
        assert u.SendMessageW(toggle, 0xf0, 0, 0)
        capture(s, "restart-setting")
        u.SendMessageW(toggle, 0xf5, 0, 0)
        post(s, 31)
        wait(lambda: not u.IsWindow(s))
        s, toggle = settings()
        assert not u.SendMessageW(toggle, 0xf0, 0, 0)
        post(s, 32)
        wait(lambda: u.SendMessageW(toggle, 0xf0, 0, 0))
        post(s, 2)  # Cancel discards the reset.
        wait(lambda: not u.IsWindow(s))
        post(panel, 39)
        d = wait(lambda: u.FindWindowW("GhostA2RustForm", "冻结模式"))
        post(d, 220)
        child = lambda i: u.GetDlgItem(d, i)
        wait(lambda: u.IsWindowVisible(child(230)))
        assert str(other.pid) in label(child(225))
        post(d, 229)
        wait(lambda: u.IsWindowVisible(child(98)), 18)
        copy = int(label(child(225)).split()[1])
        assert set(chrome_windows().values()) == {other.pid, copy}
        assert len(list(Path.cwd().glob("GhostA2-Chrome-*"))) == 1
        post(d, 2)
        wait(lambda: not u.IsWindow(d))
        for window, p in chrome_windows().items():
            if p == copy:
                u.PostMessageW(window, 16, 0, 0)
        wait(lambda: set(chrome_windows().values()) == {other.pid})
        post(panel, 12)
        post(panel, 39)
        d = wait(lambda: u.FindWindowW("GhostA2RustForm", "冻结模式"))
        post(d, 220)
        wait(lambda: u.IsWindowVisible(child(230)))
        assert str(other.pid) in label(child(225))
        post(d, 230)
        wait(lambda: u.IsWindowVisible(child(98)) or u.FindWindowW("GhostA2RustForm", "确认重启"), 18)
        assert not u.FindWindowW("GhostA2RustForm", "确认重启")
        assert not u.IsWindowEnabled(child(223)) and not u.SendMessageW(child(98), 0xf0, 0, 0)
        pid = int(label(child(225)).split()[1])
        assert other.pid != pid and other.poll() is not None
        post(d, 2)
        wait(lambda: not u.IsWindow(d))
        verify_reuse(pid)
        assert not cli("--sessions") and not cli("--freeze-status")
        Path("result.json").write_text(json.dumps(dict(original=original.pid, confirmed=previous, optOut=pid,
            restoredTab=True, cancel=True, siblingRejected=True, reuseAcrossRestart=True, separate=copy, freeze=False)))
    finally:
        if app:
            for title in ("确认重启", "冻结模式", "Ghost A2 · 设置", "Ghost A2"):
                handle = u.FindWindowW("GhostA2RustForm", title)
                if handle:
                    u.PostMessageW(handle, 16, 0, 0)
                    wait(lambda: not u.IsWindow(handle))
            app.wait(6)
        for window in chrome_windows():
            u.PostMessageW(window, 16, 0, 0)
        wait(lambda: not chrome_windows())
        original.wait(10)


if __name__ == "__main__":
    if sys.argv[1] == "--worker":
        try:
            run()
        except BaseException:
            Path("failure.txt").write_text(traceback.format_exc(), encoding="utf8")
    else:
        b.__file__ = __file__
        b.isolated(Path(sys.argv[1]).resolve(), "0", "0")
