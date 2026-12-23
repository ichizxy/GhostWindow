"""Windows x64, opt-in: python -B tests/manager.py target/release/GhostA2.exe."""
from pathlib import Path
import json
import os
import subprocess as sp
import sys
import time
import traceback
import threading

sys.dont_write_bytecode = True
import perf as b
from perf import u, k, c, ptr, w, wait, cli

def capture(h, name):
    # PrintWindow captures native controls, not the DWM composition plane.
    from PIL import Image
    time.sleep(.14)
    g = c.windll.gdi32
    rc = w.RECT()
    assert u.GetClientRect(h, c.byref(rc))
    width, height = rc.right, rc.bottom
    dc = u.GetDC(h)
    mem = g.CreateCompatibleDC(dc)
    bmp = g.CreateCompatibleBitmap(dc, width, height)
    prev = g.SelectObject(mem, bmp)
    try:
        assert u.PrintWindow(h, mem, 1)
        buf = c.create_string_buffer(width * height * 4)
        assert g.GetBitmapBits(bmp, len(buf), buf) == len(buf)
        Image.frombytes("RGB", (width, height), buf.raw, "raw", "BGRX").save(name + ".png")
    finally:
        g.SelectObject(mem, prev)
        g.DeleteObject(bmp)
        g.DeleteDC(mem)
        u.ReleaseDC(h, dc)

def label(h):
    s = c.create_unicode_buffer(512)
    assert u.SendMessageTimeoutW(h, 13, len(s), s, 34, 1000, c.byref(c.c_size_t()))
    return s.value

def post(h, action, code=0):
    assert u.PostMessageW(h, 0x111, action+(code << 16), 0)

def agent_flow(result):
    windows=cli("--windows",str(os.getpid()))
    by_handle={s["hwnd"]:s for s in windows}
    assert set(by_handle)==set(b.handles)
    a,z=[by_handle[h] for h in b.handles[:2]]
    assert a["title"]==label(b.handles[0]) and a["bounds"]["w"]==720
    def rejected(code,*args):
        r=sp.run([b.exe,*args],capture_output=True,timeout=12)
        assert r.returncode==1 and json.loads(r.stdout)["error"]==code,r.stdout
    initial = cli("--language")
    for option in initial["available"]:
        tag = option["tag"]
        assert cli("--language", tag)["language"] == tag
        rejected("invalid_language", "--language", "invalid/tag")
        assert cli("--language")["language"] == tag
    assert cli("--language", initial["language"])["language"] == initial["language"]
    rejected("identity","--add",a["id"]+"0")
    rejected("crop_range","--add",z["id"],"--crop","0","0","15","30")
    assert not cli("--sessions")
    def panel():
        h=0
        while True:
            h=u.FindWindowExW(0,h,"GhostA2RustForm",None)
            if not h or u.GetPropW(h,"GhostA2_Add_v1"):
                return h
    assert not panel()
    try:
        first=cli("--add",a["id"])
        t=str(first["token"])
        assert first["whole"] and not first["hover"] and first["rule"]
        assert "title" not in cli("--sessions")[0]
        assert cli("--sessions","--titles")[0]["title"]==a["title"]
        assert cli("--rule",t,"hoverMs=640","mode=hover")["rule"]["hoverMs"]==640
        assert cli("--set",t,"hover","on")["hover"]
        assert all(w["hwnd"]!=a["hwnd"] for w in cli("--windows"))
        rejected("confirm_rectangle","--add",z["id"],"--crop","50","60","280","160")
        assert len(cli("--sessions"))==1
        second=cli("--add",z["id"],"--crop","50","60","280","160","--assume-rect")
        assert first["owner"]==second["owner"] and "Width=280" in second["box"]
        assert cli("--release",str(second["token"]))["pending"]
        assert cli("--status",t)["hover"]
        assert not cli("--release",t)["pending"]
        rejected("token","--release",t)
        result["ai_cli"]="ok"
    finally:
        # This worker owns a new isolated desktop and its only panel.
        bar=panel()
        if bar:
            assert u.PostMessageW(bar,16,0,0)
            wait(lambda: not u.IsWindow(bar))
        wait(lambda:not cli("--sessions"))

def run():
    for title in ["项目笔记  —  周三", "音乐播放器", "团队日历"]:
        idx = len(b.handles)
        threading.Thread(target=b.fixture, daemon=True).start()
        wait(lambda: len(b.handles)>idx)
        assert u.SetWindowTextW(b.handles[idx], title)
    os.environ["GHOST_A2_TEST_PID"] = str(os.getpid())
    first, second = b.handles[:2]
    third = b.handles[2]
    result = {}
    agent_flow(result)
    for crash in (False, True):
        assert not cli("--sessions")
        args = ["--manage", str(os.getpid()), str(first), str(os.getpid()), str(second)] if crash else []
        proc = sp.Popen([b.exe,*args],stdout=sp.PIPE)
        def manager():
            if proc.poll() is not None:
                raise RuntimeError(proc.stdout.read())
            found = []
            @c.WINFUNCTYPE(c.c_int,c.c_void_p,c.c_void_p)
            def add(h,_):
                pid = w.DWORD()
                u.GetWindowThreadProcessId(h, c.byref(pid))
                if pid.value == proc.pid and u.IsWindowVisible(h) and u.GetDlgItem(h, 11):
                    found.append(h)
                return 1
            u.EnumWindows(add,0)
            return found and found[0]
        bar = None
        try:
            bar = wait(manager)
            child = lambda idx:u.GetDlgItem(bar,idx)
            listing = child(11)
            def change_language(tag, heading):
                options = cli("--language")["available"]
                index = next(i for i, opt in enumerate(options) if opt["tag"] == tag)
                assert u.SendMessageW(child(29), 0x14E, index, 0) == index  # CB_SETCURSEL
                post(bar, 29, 1)  # CBN_SELCHANGE
                wait(lambda: label(child(73)) == heading)
                assert cli("--language")["language"] == tag
            def choose(h):
                idx = next(i for i in range(u.SendMessageW(listing,0x18b,0,0)) if u.SendMessageW(listing,0x199,i,0)==h)
                assert u.SendMessageW(listing,0x186,idx,0)==idx
                post(bar,11,1)
                wait(lambda: label(child(71))==label(h))
                time.sleep(.08)
            if not crash:
                wait(lambda: u.SendMessageW(listing,0x18b,0,0)==3)
                choose(first)
                capture(bar,"picker")
                post(bar,14)
                guide = wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2 · 使用教程"))
                wait(lambda:u.IsWindowVisible(guide))
                for i in range(4):
                    if i:
                        post(guide,111)
                    capture(guide,"guide"+str(i))
                assert label(u.GetDlgItem(guide,111))=="复制给 AI"
                change_language("en-US", "Display rule")
                wait(lambda: label(u.GetDlgItem(guide,111))=="Copy for AI")
                assert label(guide)=="Ghost A2 · Guide"
                assert label(child(15))=="Manage window"
                capture(guide,"guide-en3")
                for i in range(3):
                    post(guide,100+i)
                    capture(guide,"guide-en"+str(i))
                change_language("zh-CN", "显示规则")
                assert u.PostMessageW(guide,0x100,27,0)
                wait(lambda:not u.IsWindow(guide))
                assert u.PostMessageW(bar,0x100,112,0)
                guide = wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2 · 使用教程"))
                wait(lambda:u.IsWindowVisible(guide))
                post(guide,102)
                wait(lambda:"Ctrl+Alt+F10" in label(u.GetDlgItem(guide,125)))
                post(guide,110)
                wait(lambda:not u.IsWindow(guide))
                result["tutorial"]="ok"
                result["preview"] = label(child(72))
                post(bar,15)
                wait(lambda: len(cli("--sessions"))==1 and u.IsWindowVisible(child(18)))
                choose(second)
                post(bar,51)
                wait(lambda:u.IsWindowVisible(child(16)))
                post(bar,15)
                wait(lambda:len(cli("--sessions"))==2)
            rows = {r["hwnd"]:str(r["token"]) for r in cli("--sessions")}
            assert set(rows)=={first,second}
            x,y = rows[first],rows[second]
            assert cli("--rule",x,"mode=hover","hoverMs=721")["rule"]["hoverMs"]==721
            assert cli("--rule",y,"mode=hold","hold=Alt","holdMs=130")["rule"]["hold"]=="Alt"
            assert cli("--set",x,"hover","on")["hover"]
            assert cli("--set",y,"hold","on")["hidden"]
            assert cli("--status",x)["rule"]["hoverMs"]==721
            assert not u.IsWindowVisible(second)
            if crash:
                assert cli("--set",x,"show","off")["hidden"]
                proc.kill()
            else:
                bad = sp.run([b.exe,"--rule",y,"hold=Ctrl+Alt+F11"], capture_output=True)
                assert bad.returncode == 1 and json.loads(bad.stdout)["error"]=="rule_conflict"
                assert cli("--status",y)["rule"]["hold"]=="Alt"
                choose(second)
                capture(bar,"hidden")
                assert cli("--set",y,"show","on")["visible"]
                wait(lambda: label(child(72))!="窗口已隐藏")
                capture(bar,"rules")
                assert u.SendMessageW(child(52),12,0,"419")
                change_language("en-US", "Display rule")
                assert label(child(52))=="419" and label(child(71))==label(second)
                assert cli("--status",x)["hover"] and cli("--status",y)["rule"]["holdMs"]==130
                capture(bar,"rules-en")
                change_language("zh-CN", "显示规则")
                assert label(child(52))=="419"
                result["languages"]="ok"
                assert u.SendMessageW(child(9),12,0,"日历")
                time.sleep(.12)
                capture(bar,"search")
                assert label(child(9))=="日历",label(child(9))
                wait(lambda: u.SendMessageW(listing,0x18b,0,0)==1)
                assert label(child(71))==label(third)
                assert u.SendMessageW(child(9),12,0,"")
                wait(lambda: u.SendMessageW(listing,0x18b,0,0)==3)
                choose(third)
                def begin_crop():
                    assert u.SetWindowPos(third,0,0,0,0,0,0x13)
                    post(bar,28)
                    overlay = wait(lambda: u.FindWindowW("GhostA2RustSelect",None))
                    owner=w.DWORD()
                    u.GetWindowThreadProcessId(overlay,c.byref(owner))
                    assert owner.value==proc.pid
                    wait(lambda: u.IsWindowVisible(overlay) and not u.IsWindowVisible(bar))
                    return overlay
                # A window without an explicit region asks for consent after
                # mouse-up. Cancel must not leave a lease or a changed region.
                r=w.RECT()
                for accept in (False,True):
                    overlay = begin_crop()
                    assert u.PostMessageW(overlay,0x201,1,380+(240<<16))
                    assert u.PostMessageW(overlay,0x202,0,60+(60<<16))
                    dialog = wait(lambda: u.FindWindowW("#32770","Ghost A2 · 确认恢复方式"))
                    wait(lambda: u.IsWindowVisible(dialog) and u.GetDlgItem(dialog,6))
                    owner=w.DWORD()
                    u.GetWindowThreadProcessId(dialog,c.byref(owner))
                    assert owner.value==proc.pid and u.GetWindow(dialog,4)==bar
                    assert u.GetWindowRgnBox(third,c.byref(r))==0
                    button=6 if accept else (2 if u.GetDlgItem(dialog,2) else 7)
                    assert u.GetDlgItem(dialog,button)
                    assert u.PostMessageW(u.GetDlgItem(dialog,button),0xf5,0,0) # BM_CLICK
                    if accept:
                        wait(lambda: "320" in label(child(77)))
                        assert u.GetWindowRgnBox(third,c.byref(r))==2
                        post(bar,18)
                    wait(lambda: not u.GetPropW(third,"GhostA2_151005_Lease") and u.IsWindowVisible(child(28)))
                    assert u.GetWindowRgnBox(third,c.byref(r))==0
                result["consent"]="ok"

                # An explicit region needs no extra consent and must be restored.
                region = c.windll.gdi32.CreateRectRgn(0,0,720,480)
                assert region and u.SetWindowRgn(third,region,1)
                overlay = begin_crop()
                assert u.PostMessageW(overlay,0x100,27,0)
                wait(lambda: u.IsWindowVisible(bar) and len(cli("--sessions"))==2)
                assert not u.GetPropW(third,"GhostA2_151005_Lease")
                result["cancel"]="ok"
                overlay = begin_crop()
                assert u.PostMessageW(overlay,0x201,1,60+(60<<16))
                assert u.PostMessageW(overlay,0x200,1,380+(240<<16))
                capture(overlay,"drag")
                key,alpha,flags = w.DWORD(),c.c_ubyte(),w.DWORD()
                assert u.GetLayeredWindowAttributes(overlay,c.byref(key),c.byref(alpha),c.byref(flags))
                assert flags.value==3 and 0<alpha.value<255
                from PIL import Image
                with Image.open("drag.png") as im:
                    assert im.getpixel((120,120)) == (255,0,255)
                    assert im.getpixel((420,120)) != (255,0,255)
                r=w.RECT()
                assert u.GetWindowRgnBox(third,c.byref(r))==2 and r.right==720 and r.bottom==480
                assert u.PostMessageW(overlay,0x202,0,380+(240<<16))
                wait(lambda: "320" in label(child(77)))
                capture(bar,"cropped")
                result["live_aperture"]="ok"
                sessions=cli("--sessions")
                assert len(sessions)==3
                z=str(next(s for s in sessions if s["hwnd"]==third)["token"])
                assert cli("--set",z,"show","off")["hidden"]
                assert u.GetWindowRgnBox(third,c.byref(w.RECT()))==1
                assert cli("--status",x)["hover"] and cli("--status",y)["visible"]
                assert cli("--release",z)["pending"]
                r=w.RECT()
                assert u.GetWindowRgnBox(third,c.byref(r))==2 and r.right==720 and r.bottom==480
                result["mixed"]="ok"

                choose(second)
                assert u.SendMessageW(child(52),12,0,"420")
                post(bar,15)
                wait(lambda: not u.IsWindowVisible(second))
                assert cli("--status",y)["rule"]["holdMs"]==420
                assert cli("--status",x)["rule"]["hoverMs"]==721
                post(bar,15)
                wait(lambda: u.IsWindowVisible(second))
                # Shared hold chord has one OS registration. Releasing one
                # window must leave the other's chord available.
                assert cli("--rule",y,"hold=Ctrl+Alt+F9")["activeKeys"]["hold"]=="Ctrl+Alt+F9"
                assert cli("--rule",x,"mode=hold","hold=Ctrl+Alt+F9")["hold"]
                assert cli("--release",x)["pending"]
                assert cli("--status")["hwnd"]==second
                assert cli("--status",y)["activeKeys"]["hold"]=="Ctrl+Alt+F9"
                choose(second)
                post(bar,18)
                wait(lambda:not cli("--sessions"))
                assert u.PostMessageW(bar,16,0,0)
            proc.wait(10)
            assert crash or proc.returncode==0
            wait(lambda:not cli("--sessions"))
            for h in b.handles:
                assert u.IsWindowVisible(h) and not u.GetPropW(h,"GhostA2_151005_Lease")
            result["crash" if crash else "normal"]="ok"
        finally:
            if proc.poll() is None:
                if bar:
                    u.PostMessageW(bar,16,0,0)
                try:
                    proc.wait(4)
                except sp.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            wait(lambda:not cli("--sessions"))
    Path("result.json").write_text(json.dumps(result))

if __name__=="__main__":
    if sys.argv[1]!="--worker":
        b.__file__=__file__
        b.isolated(Path(sys.argv[1]).resolve(),"0","0")
    else:
        try:
            buf=c.create_unicode_buffer(128)
            desk=ptr(u.GetThreadDesktop(k.GetCurrentThreadId()))
            assert u.GetUserObjectInformationW(desk,2,buf,c.sizeof(buf),None)
            assert buf.value==sys.argv[2] and Path.cwd().name==buf.value
            assert u.SetProcessDpiAwarenessContext(ptr(-4))
            run()
        except BaseException:
            Path("failure.txt").write_text(traceback.format_exc(), encoding="utf8")
        finally:
            for h in b.handles:
                u.PostMessageW(h,16,0,0)
