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

def icon_visible(h, icon):
    # Draw the title or executable icon on light and dark backgrounds.
    assert icon
    g = c.windll.gdi32
    dc = u.GetDC(h)
    mem = g.CreateCompatibleDC(dc)
    bmp = g.CreateCompatibleBitmap(dc,32,32)
    prev = g.SelectObject(mem,bmp)
    def pixels():
        buf = c.create_string_buffer(32*32*4)
        assert g.GetBitmapBits(bmp,len(buf),buf)==len(buf)
        return buf.raw[0::4]+buf.raw[1::4]+buf.raw[2::4]
    try:
        for rop in (0x42,0xff0062):
            assert g.PatBlt(mem,0,0,32,32,rop)
            before=pixels()
            assert u.DrawIconEx(mem,0,0,icon,32,32,0,0,3)
            if pixels()!=before:
                return True
        return False
    finally:
        g.SelectObject(mem,prev)
        g.DeleteObject(bmp)
        g.DeleteDC(mem)
        u.ReleaseDC(h,dc)

def label(h):
    s = c.create_unicode_buffer(512)
    assert u.SendMessageTimeoutW(h, 13, len(s), s, 34, 1000, c.byref(c.c_size_t()))
    return s.value

def post(h, action, code=0):
    assert u.PostMessageW(h, 0x111, action+(code << 16), 0)

def select_tray(dialog, mode):
    combo=u.GetDlgItem(dialog,98)
    assert u.SendMessageW(combo,0x14e,mode,0)==mode
    post(dialog,98,1)  # CBN_SELCHANGE
    wait(lambda:bool(u.IsWindowVisible(u.GetDlgItem(dialog,204)))==(mode==2))

def allow_freeze(panel):
    # This only opts into the feature in a fresh, disposable test install.
    assert not u.IsWindowVisible(u.GetDlgItem(panel,39))
    post(panel,10)
    h=wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2 · 设置"))
    wait(lambda:u.IsWindowVisible(h))
    toggle=u.GetDlgItem(h,101)
    assert toggle and not u.SendMessageW(toggle,0xf0,0,0)
    assert not u.IsWindowVisible(u.GetDlgItem(h,100))
    u.SendMessageW(toggle,0xf5,0,0)
    wait(lambda:u.IsWindowVisible(u.GetDlgItem(h,100)))
    assert u.SendMessageW(u.GetDlgItem(h,100),0xf0,0,0)
    post(h,31)
    wait(lambda:not u.IsWindow(h) and u.IsWindowVisible(u.GetDlgItem(panel,39)))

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
    rejected("identity","--freeze","direct",a["id"]+"0")
    rejected("freeze_siblings","--freeze","direct",a["id"])
    assert not cli("--freeze-status")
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
        assert "freeze" not in first and not cli("--freeze-status")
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
        token=str(second["token"])
        for lease in (token,t):
            hwnd=cli("--status",lease)["hwnd"]
            original=u.GetWindowLongW(hwnd,-20)
            state=cli("--rule",lease,"hideSwitcher=on")
            assert state["toolWindow"] and not state["taskbarWanted"] and state["visible"],state
            assert (u.GetWindowLongW(hwnd,-20)&0x40080)==0x80
            rejected("switcher_hidden","--set",lease,"taskbar","on")
            assert cli("--set",lease,"show","off")["hidden"]
            off=cli("--rule",lease,"hideSwitcher=off")
            assert off["hidden"] and not off["toolWindow"],off
            assert (u.GetWindowLongW(hwnd,-20)&0x40080)==(original&0x40080)
            assert cli("--set",lease,"show","on")["visible"]
            rule=cli("--rule",lease,"opacity=80","marginPx=8","revealMs=145","strategy=alpha","latch=on")["rule"]
            assert rule["revealMs"]==145 and rule["marginPx"]==8 and rule["latch"] and rule["strategy"]=="alpha",rule
            assert cli("--status",lease)["alpha"]==204
            hidden=cli("--set",lease,"show","off")
            assert hidden["visible"] and hidden["hidden"] and hidden["alpha"]==0,hidden
            assert cli("--rule",lease,"strategy=native")["hidden"]
            assert cli("--rule",lease,"strategy=alpha")["alpha"]==0
            assert cli("--set",lease,"show","on")["alpha"]==204
            assert cli("--rule",lease,"opacity=100","strategy=native","latch=off")["alpha"] is None
            rejected("invalid_opacity","--rule",lease,"opacity=0")
        result["switcher"]="ok"
        result["opacity"]="ok"
        assert cli("--set",t,"hover","on")["hover"]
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

def preferences_flow(result):
    # Only copied test installs and this worker's windows can be matched.
    assert not cli("--profiles")
    app=str(Path(sys.executable).resolve())
    saved=cli("--profile",app,"mode=hover","revealMs=180","marginPx=7","hold=XButton1","latch=on")[0]
    assert not saved["auto"] and saved["rule"]["hold"]=="XButton1"
    assert cli("--profiles")==[saved]
    for auto in (False,True):
        proc=sp.Popen([b.exe],stdout=sp.PIPE)
        bar=None
        try:
            bar=wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2"))
            wait(lambda:u.GetPropW(bar,"GhostA2_Add_v1"))
            child=lambda i:u.GetDlgItem(bar,i)
            def form(action,title):
                post(bar,action)
                h=wait(lambda:u.FindWindowW("GhostA2RustForm",title))
                wait(lambda:u.IsWindowVisible(h))
                return h
            def press(h,idx):
                post(h,idx)
                wait(lambda:not u.IsWindow(h))
            if not auto:
                wait(lambda:label(child(53))=="180")
                assert not cli("--sessions")
                capture(bar,"hover-options")
                post(bar,39)  # A queued command cannot bypass the disabled switch.
                wait(lambda:"全局设置" in label(child(76)))
                assert not u.FindWindowW("GhostA2RustForm","冻结模式")
                allow_freeze(bar)
                assert cli("--freeze","job",app)["freezeEnabled"]
                h=form(39,"冻结模式")
                advertised=any("--freeze state ID" in row["usage"] for row in cli("--help","--json")["commands"])
                assert bool(u.GetDlgItem(h,232))==advertised
                if advertised:
                    assert label(u.GetDlgItem(h,232))=="Win11 原生"
                    wait(lambda:label(u.GetDlgItem(h,70)))
                    assert "同进程有其他窗口" in label(u.GetDlgItem(h,70))
                    assert not u.IsWindowEnabled(u.GetDlgItem(h,223))
                    assert u.GetPropW(u.GetDlgItem(h,232),"Picked")
                    capture(h,"freeze-native-blocked")
                    post(h,220)
                    wait(lambda:not label(u.GetDlgItem(h,70)))
                capture(h,"freeze-launch")
                post(h,221)
                wait(lambda:label(u.GetDlgItem(h,70)))
                assert not u.IsWindowEnabled(u.GetDlgItem(h,223))
                capture(h,"freeze-blocked")
                press(h,2)
                assert not cli("--freeze-status") and not cli("--sessions")
                result["freeze_consent"]="ok"
                h=form(10,"Ghost A2 · 设置")
                post(h,32)
                wait(lambda:not u.IsWindowVisible(u.GetDlgItem(h,100)))
                press(h,2)
                assert u.IsWindowVisible(child(39))
                h=form(10,"Ghost A2 · 设置")
                for radio in (51,50):
                    u.SendMessageW(u.GetDlgItem(h,radio),0xf5,0,0)
                    wait(lambda:bool(u.IsWindowEnabled(u.GetDlgItem(h,96)))==(radio==50))
                    assert u.SendMessageW(u.GetDlgItem(h,radio),0xf0,0,0)
                    assert not u.SendMessageW(u.GetDlgItem(h,101-radio),0xf0,0,0)
                assert u.SendMessageW(u.GetDlgItem(h,58),12,0,"120")
                assert u.SendMessageW(u.GetDlgItem(h,98),0x147,0,0)==0
                select_tray(h,1)
                combo=u.GetDlgItem(h,95)
                initial=u.SendMessageW(combo,0x147,0,0)
                assert initial in (0,1)
                u.SendMessageW(combo,0x14f,1,0)  # CB_SHOWDROPDOWN
                assert u.SendMessageW(combo,0x157,0,0)
                popup=wait(lambda:u.FindWindowW("ComboLBox",None))
                capture(popup,"hide-strategies")
                u.SendMessageW(combo,0x14f,0,0)
                assert u.SendMessageW(combo,0x14e,1-initial,0)==1-initial
                assert u.SendMessageW(combo,0x14e,initial,0)==initial
                result["native_controls"]="ok"
                capture(h,"defaults")
                press(h,31)
                assert cli("--tray-icon")["transparentTray"]
                wait(lambda:u.GetPropW(bar,"GhostA2_TransparentTray"))
                title=u.GetPropW(bar,"GhostA2_TrayIcon")
                assert title and u.SendMessageW(bar,0x7f,0,0)==c.c_int(title).value  # WM_GETICON
                assert icon_visible(bar,ptr(title))
                icons=(ptr*2)()
                assert c.windll.shell32.ExtractIconExW(str(b.exe),0,c.byref(icons,0),c.byref(icons,c.sizeof(ptr)),1)==2
                try:
                    assert all(icon_visible(bar,ptr(icon)) for icon in icons)
                finally:
                    for icon in icons: u.DestroyIcon(ptr(icon))
                assert cli("--settings")["revealMs"]==120
                assert label(child(53))=="180"
                h=form(30,"窗口高级设置")
                assert label(u.GetDlgItem(h,92))=="7"
                assert u.SendMessageW(u.GetDlgItem(h,93),12,0,"0")
                post(h,1)
                wait(lambda:label(u.GetDlgItem(h,70)))
                assert u.SendMessageW(u.GetDlgItem(h,93),12,0,"80")
                u.SendMessageW(u.GetDlgItem(h,97),0xf1,1,0)
                capture(h,"advanced")
                press(h,1)
                h=form(31,"应用规则")
                box=u.GetDlgItem(h,13)
                assert not u.SendMessageW(box,0xf0,0,0)
                u.SendMessageW(box,0xf1,1,0)
                capture(h,"profiles")
                press(h,1)
                saved=cli("--profiles")[0]
                assert saved["auto"] and saved["rule"]["opacity"]==80 and saved["rule"]["hideSwitcher"]
                time.sleep(2.2)
                assert not cli("--sessions")
                # A new eligible window is picked up even without refreshing the list.
                count=len(b.handles)
                threading.Thread(target=b.fixture,daemon=True).start()
                wait(lambda:len(b.handles)>count)
            assert u.GetPropW(bar,"GhostA2_TransparentTray")
            assert cli("--freeze","job",app)["freezeEnabled"]
            if auto:
                h=form(10,"Ghost A2 · 设置")
                assert u.SendMessageW(u.GetDlgItem(h,101),0xf0,0,0)
                u.SendMessageW(u.GetDlgItem(h,101),0xf5,0,0)
                press(h,31)
                assert not cli("--freeze","job",app)["freezeEnabled"]
                assert not u.IsWindowVisible(child(39))
                result["freeze_gate"]="ok"
            watched=b.handles[0] if auto else b.handles[-1]
            def ready():
                rows=cli("--sessions")
                if any(s["hwnd"]==watched for s in rows) and all(s.get("hover") and s.get("rule") for s in rows):
                    return rows
            rows=wait(ready,12)
            assert all(s["whole"] and s["hover"] and s["rule"]==saved["rule"] and s["alpha"]==204 and s["toolWindow"] for s in rows),rows
            row=next(s for s in rows if s["hwnd"]==watched)
            cli("--release",str(row["token"]))
            time.sleep(2.2)
            assert not u.GetPropW(row["hwnd"],"GhostA2_151005_Lease")
        finally:
            if bar: u.PostMessageW(bar,16,0,0)
            proc.wait(8)
            wait(lambda:not cli("--sessions"))
    assert all(not u.GetWindowLongW(h,-20)&0x80080 for h in b.handles)
    assert not cli("--tray-icon","normal")["transparentTray"]
    result["tray_mode"]="ok"
    assert cli("--profile",app,"remove")==[]
    assert cli("--settings","default")["revealMs"]==0
    result["profiles"]="ok"

def hidden_tray_flow(result):
    def reopen(bar):
        assert not u.IsWindowVisible(bar)
        sp.run([b.exe],check=True,capture_output=True,timeout=5)
        wait(lambda:u.IsWindowVisible(bar))
        assert u.GetPropW(bar,"GhostA2_HiddenTray")

    def settings(action=10):
        post(bar,action)
        d=wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2 · 设置"))
        wait(lambda:u.IsWindowVisible(d))
        return d

    def finish(d,button):
        post(d,button)
        wait(lambda:not u.IsWindow(d))

    cli("--keys","toolbar=Ctrl+Alt+F8")
    for phase in ("hide","restart","conflict"):
        if phase=="conflict":
            assert u.RegisterHotKey(None,0x44,3,119)
        p=sp.Popen([b.exe],stdout=sp.PIPE)
        bar=None
        try:
            bar=wait(lambda:u.FindWindowW("GhostA2RustForm","Ghost A2"))
            wait(lambda:u.GetPropW(bar,"GhostA2_Add_v1"))
            if phase=="conflict":
                assert not u.GetPropW(bar,"GhostA2_HiddenTray")
                assert cli("--tray-icon")["hiddenTray"]
                assert "F8" in label(u.GetDlgItem(bar,76))
                continue
            if phase=="hide":
                d=settings(205)  # Same review as Hide tray icon… in the menu
                hint=u.GetDlgItem(d,204)
                assert "Ctrl+Alt+F8" in label(hint) and "GhostA2.exe" in label(hint)
                assert u.IsWindowVisible(hint) and not cli("--tray-icon")["hiddenTray"]
                finish(d,2)
                assert not u.GetPropW(bar,"GhostA2_HiddenTray")
                d=settings()
                select_tray(d,2)
                capture(d,"hide-tray")
                assert "隐藏" in label(u.GetDlgItem(d,31))
                finish(d,31)
            wait(lambda:u.GetPropW(bar,"GhostA2_HiddenTray"))
            assert cli("--tray-icon")=={"transparentTray":False,"hiddenTray":True}
            assert not u.RegisterHotKey(None,0x44,3,119)
            assert u.PostMessageW(bar,0x312,0x377,0)
            wait(lambda:not u.IsWindowVisible(bar))
            reopen(bar)
            if phase=="hide":
                row=cli("--windows",str(os.getpid()))[0]
                token=str(cli("--add",row["id"])["token"])
                cli("--set",token,"toolbar","off")
                reopen(bar)
                assert cli("--status",token)["hwnd"]==row["hwnd"]
                cli("--release",token)
                assert not cli("--sessions")
                assert not u.RegisterHotKey(None,0x44,3,119)
            for visible in (False,True):
                assert u.PostMessageW(bar,0x312,0x377,0)
                wait(lambda:bool(u.IsWindowVisible(bar))==visible)
        finally:
            if bar: u.PostMessageW(bar,16,0,0)
            p.wait(8)
            if phase=="conflict":
                assert u.UnregisterHotKey(None,0x44)
    b.original=u.GetWindowRgnBox(b.handles[0],c.byref(w.RECT()))
    with b.session() as (send,_,_):
        send(6,0)
        reopen(send.bar)
    assert not cli("--tray-icon","normal")["hiddenTray"]
    result["tray_reopen"]="ok"

def run():
    for title in ["项目笔记  —  周三", "音乐播放器", "团队日历"]:
        idx = len(b.handles)
        threading.Thread(target=b.fixture, daemon=True).start()
        wait(lambda: len(b.handles)>idx)
        assert u.SetWindowTextW(b.handles[idx], title)
    os.environ["GHOST_A2_TEST_PID"] = str(os.getpid())
    first, second = b.handles[:2]
    third = b.handles[2]
    # Exercise restoration both with and without WS_EX_APPWINDOW.
    u.SetWindowLongW(first,-20,u.GetWindowLongW(first,-20)|0x40000)
    assert u.GetWindowLongW(first,-20)&0x40000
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
                post(bar,1000+index)  # language popup WM_COMMAND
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
                # Real menu labels and checked state on the worker's private desktop.
                for button,first_cmd,entries in [(34,900,4),(29,1000,len(cli("--language")["available"]))]:
                    post(bar,button)
                    try:
                        popup=wait(lambda:u.FindWindowW("#32768",None))
                        menu=wait(lambda:u.SendMessageW(popup,0x1e1,0,0))  # MN_GETHMENU
                        assert u.GetMenuItemCount(menu)==entries
                        assert u.GetMenuItemID(menu,0)==first_cmd
                        assert sum(bool(u.GetMenuState(menu,i,0x400)&8) for i in range(entries))==1
                    finally:
                        u.SendMessageW(bar,0x1f,0,0)  # WM_CANCELMODE
                    wait(lambda:not u.FindWindowW("#32768",None))
                result["menus"]="ok"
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
                assert cli("--rule",x,"strategy=alpha","opacity=60","hideSwitcher=on")["alpha"]==153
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
                for msg,btn,name in [(0x207,0,"MButton"),(0x20b,1,"XButton1"),(0x20b,2,"XButton2")]:
                    old=label(child(16))
                    post(bar,16)
                    wait(lambda:label(child(16))!=old)
                    assert u.PostMessageW(child(16),msg,btn<<16,0)
                    wait(lambda:label(child(16))==name)
                post(bar,20)
                wait(lambda:cli("--status",y)["rule"]["hold"]=="XButton2")
                result["mouse_recording"]="ok"
                for action,title,shot in [(30,"Window options","advanced-en"),(10,"Ghost A2 · Settings","defaults-en"),(31,"App rules","profiles-en")]:
                    post(bar,action)
                    dialog=wait(lambda:u.FindWindowW("GhostA2RustForm",title))
                    wait(lambda:u.IsWindowVisible(dialog))
                    capture(dialog,shot)
                    post(dialog,2)
                    wait(lambda:not u.IsWindow(dialog))
                change_language("zh-CN", "显示规则")
                assert label(child(52))=="419"
                result["languages"]="ok"
                # Only the first rule is running. Sort commands must not redirect
                # the pending edit to another HWND.
                count=lambda:u.SendMessageW(listing,0x18b,0,0)
                at=lambda i:u.SendMessageW(listing,0x199,i,0)
                assert at(0)==first and at(1)==second
                for cmd,caption in [(901,"应用名称"),(903,"进程 ID")]:
                    post(bar,cmd)
                    wait(lambda:label(child(34))==caption)
                post(bar,902)
                wait(lambda:label(child(34))=="窗口标题")
                assert [at(i) for i in range(3)]==sorted(b.handles,key=label)
                assert label(child(71))==label(second) and label(child(52))=="419"
                post(bar,33)
                wait(lambda:count()==1)
                assert at(0)==first
                capture(bar,"active")
                assert u.SendMessageW(child(9),12,0,"PYTHON "+str(os.getpid())+" 项目")
                wait(lambda:label(child(35))=="清空")
                assert count()==1 and at(0)==first
                assert u.SendMessageW(child(9),12,0,"unmatched-query")
                wait(lambda:not count())
                assert not u.IsWindowVisible(child(15))
                capture(bar,"empty")
                post(bar,36)
                wait(lambda:count()==1)
                assert not label(child(9))
                assert u.SendMessageW(child(9),12,0,"  项目   ")
                wait(lambda:label(child(35))=="清空")
                post(bar,35)
                wait(lambda:not label(child(9)))
                post(bar,32)
                post(bar,900)
                wait(lambda:count()==3 and at(0)==first)
                result["filter_sort"]="ok"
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
                before=cli("--status",z)
                assert u.IsWindowVisible(child(37)) and u.GetPropW(child(37),"Picked")
                assert u.SendMessageW(child(52),12,0,"521")
                post(bar,38)
                wait(lambda:u.GetPropW(child(38),"Picked"))
                assert label(child(52))=="521"
                capture(bar,"crop-focus")
                after=cli("--status",z)
                for key in ("token","box","whole","hidden","bounds","rule"):
                    assert before[key]==after[key], key
                post(bar,37)
                wait(lambda:u.GetPropW(child(37),"Picked"))
                assert cli("--set",z,"show","off")["hidden"]
                wait(lambda:label(child(72))=="窗口已隐藏")
                post(bar,38)
                wait(lambda:u.GetPropW(child(38),"Picked"))
                assert cli("--status",z)["hidden"]
                result["preview_modes"]="ok"
                assert u.GetWindowRgnBox(third,c.byref(w.RECT()))==1
                assert cli("--status",x)["hover"] and cli("--status",y)["visible"]
                assert cli("--release",z)["pending"]
                r=w.RECT()
                assert u.GetWindowRgnBox(third,c.byref(r))==2 and r.right==720 and r.bottom==480
                result["mixed"]="ok"

                choose(second)
                wait(lambda:not u.IsWindowVisible(child(38)))
                assert not u.IsWindowVisible(child(37))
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
                assert not (u.GetWindowLongW(h,-20)&0x80080)
            assert u.GetWindowLongW(first,-20)&0x40000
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
    preferences_flow(result)
    hidden_tray_flow(result)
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
