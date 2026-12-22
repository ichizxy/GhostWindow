public sealed partial class PreviewPattern
{
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern IntPtr CreateWindowEx(int ex, string cls, string title, uint style, int x, int y,
        int width, int height, IntPtr parent, IntPtr id, IntPtr instance, IntPtr param);
    [DllImport("user32")] static extern int SendMessage(IntPtr h, int msg, int wp, int lp);
    [DllImport("user32")] static extern IntPtr GetCapture();
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32")] static extern bool GetLayeredWindowAttributes(IntPtr h, out uint key,
        out byte alpha, out uint flags);
    [DllImport("user32")] static extern int GetWindowLong(IntPtr h, int index);

    readonly Rectangle buttonBox = new Rectangle(80, 60, 200, 80);
    readonly TextBox edit = new TextBox { Multiline = true, Bounds = new Rectangle(80, 200, 480, 80) };
    readonly Button disabled = new Button { Enabled = false, Bounds = new Rectangle(340, 60, 200, 80) };
    IntPtr button;
    IntPtr parkedPreview;
    int commands, clicks, editDowns, previousCommands, previousExpected;
    public List<string> Trace = new List<string>();
    public List<string> Failures = new List<string>();

    public void Setup(bool managed)
    {
        IntPtr parent = Handle;
        if (managed) {
            var b = new Button { FlatStyle = FlatStyle.System, Text = "System", Bounds = buttonBox };
            b.Click += delegate { clicks++; };
            Controls.Add(b);
            button = b.Handle;
        } else {
            button = CreateWindowEx(0, "BUTTON", "Win32", 0x50000000,
                buttonBox.X, buttonBox.Y, buttonBox.Width, buttonBox.Height,
                parent, (IntPtr)22, IntPtr.Zero, IntPtr.Zero);
            Check(button != IntPtr.Zero, "CreateWindowEx");
        }
        edit.MouseDown += delegate { editDowns++; };
        Controls.Add(edit);
        Controls.Add(disabled);
    }

    protected override void WndProc(ref Message m)
    {
        // The source thread may activate a child locally without moving the system foreground.
        if (parkedPreview != IntPtr.Zero && m.Msg == 6 && (m.WParam.ToInt64() & 0xffff) != 0) {
            bool foreground = GetForegroundWindow() == Handle;
            Trace.Add("source.WM_ACTIVATE: foreground=" + foreground);
            if (foreground) Failures.Add("source stole foreground");
        }
        if (m.Msg == 0x111 && button != IntPtr.Zero && m.LParam == button &&
            (m.WParam.ToInt64() >> 16) == 0) commands++; // WM_COMMAND / BN_CLICKED
        base.WndProc(ref m);
    }

    static void Deliver(Process p, IntPtr h, uint msg, int wp, int lp)
    {
        Check(Array.IndexOf(Previews(p, false), h) >= 0 && Owns(p,h) &&
            PostMessage(h,msg,new IntPtr(wp),new IntPtr(lp)), "Failed post: " + msg);
    }

    bool Parked()
    {
        uint key, flags;
        byte alpha;
        return IsWindowVisible(Handle) && GetLayeredWindowAttributes(Handle, out key, out alpha, out flags)
            && (flags & 2) != 0 && alpha == 0;
    }

    void CheckParked(string phase)
    {
        if (parkedPreview == IntPtr.Zero) return;
        bool foreground = GetForegroundWindow() == parkedPreview;
        bool parked = Parked();
        Trace.Add(phase + ": previewForeground=" + foreground + " parked=" + parked);
        Check(foreground && parked, "Preview lost foreground or source restored at " + phase);
    }

    public void FocusParkedPreview(Process p, IntPtr h)
    {
        var timer = Stopwatch.StartNew();
        while (!Parked() && !p.HasExited && timer.ElapsedMilliseconds < 3000) Pump(20);
        Check(Parked(), "Source not parked");
        Check(Array.IndexOf(Previews(p, false), h) >= 0 && Owns(p,h) && SetForegroundWindow(h),
            "Cannot activate test preview");
        parkedPreview = h;
        Pump(100);
        CheckParked("start");
    }

    public void ReturnToSource(Process p, IntPtr h)
    {
        Check(Owns(p,h) && h == parkedPreview && GetForegroundWindow() == h, "Preview interrupted");
        parkedPreview = IntPtr.Zero;
        Check(SetForegroundWindow(Handle), "Cannot activate fixture source");
        var timer = Stopwatch.StartNew();
        while ((GetWindowLong(Handle, -20) & 0x80020) != 0 && timer.ElapsedMilliseconds < 3000) Pump(20);
        Check(GetForegroundWindow() == Handle && IsWindowVisible(Handle) &&
              (GetWindowLong(Handle, -20) & 0x80020) == 0, "Source activation did not restore it");
        Trace.Add("source.foreground: restored_ms=" + timer.ElapsedMilliseconds);
        // Real WM_KILLFOCUS must unbind the editor. A stale message must not reach it.
        Deliver(p,h,0x102,'z',1);
        Pump(150);
        Check(edit.Text == "xy7" && GetForegroundWindow() == Handle, "Binding survived focus loss");
        Trace.Add("edit.afterBlur: length=" + edit.TextLength);
    }

    int Position(IntPtr h, Rectangle rect)
    {
        var a = Area(h);
        double scale = Math.Min((double)a.Width / Width, (double)a.Height / Height);
        int x = (int)(a.Width/2.0 + (rect.Left + rect.Width/2 - Width/2)*scale);
        int y = (int)(a.Height/2.0 + (rect.Top + rect.Height/2 - Height/2)*scale);
        return y << 16 | x;
    }

    void Observe(string phase, int expected, bool managed, bool released)
    {
        CheckParked(phase);
        bool pushed = (SendMessage(button, 0xf2, 0, 0) & 4) != 0; // BM_GETSTATE / BST_PUSHED
        bool captured = GetCapture() == button;
        Trace.Add(phase + ": commands=" + commands + " clicks=" + clicks +
            " pushed=" + pushed + " capture=" + captured);
        // WinForms may handle BM_CLICK in PerformClick without notifying the parent.
        bool duplicate = commands - previousCommands > expected - previousExpected;
        if ((managed ? clicks : commands) != expected || duplicate || (released && (pushed || captured)))
            Failures.Add(phase);
        previousCommands = commands;
        previousExpected = expected;
    }

    public void Exercise(Process p, IntPtr h, bool managed)
    {
        int pos = Position(h, buttonBox);
        int outside = Position(h, edit.Bounds);
        int expected = 0;
        foreach (string step in new [] { "first", "cancel", "off", "retry", "outside", "retryOutside" }) {
            Deliver(p,h,0x200,0,pos);
            Deliver(p,h,0x201,1,pos);
            Pump(100);
            Observe(step + ".down",expected,managed,false);
            int up = pos;
            if (step == "cancel") {
                Key(p,h,Keys.F8);
                Pump(150);
                Observe("cancel.F8",expected,managed,true);
            } else if (step == "outside") {
                up = outside;
                Deliver(p,h,0x200,1,up);
                Pump(100);
            } else if (step != "off") expected++;
            Deliver(p,h,0x202,0,up);
            Pump(250);
            Observe(step + ".up",expected,managed,true);
            if (step == "off") { Key(p,h,Keys.F8); Pump(150); }
        }
        Deliver(p,h,0x200,0,outside);
        Deliver(p,h,0x201,1,outside);
        Pump(100);
        CheckParked("edit.down");
        Deliver(p,h,0x202,0,outside);
        Pump(150);
        Deliver(p,h,0x102,'x',1);
        Pump(150);
        CheckParked("edit.char");
        if (editDowns != 1 || edit.Text != "x") Failures.Add("edit.initial");
        Deliver(p,h,0x200,0,Position(h,disabled.Bounds));
        Pump(150);
        Deliver(p,h,0x102,'y',1);
        Deliver(p,h,0x102,'7',1);
        Pump(300);
        Trace.Add("edit: downs=" + editDowns + " length=" + edit.TextLength);
        if (edit.Text != "xy7") Failures.Add("edit.afterDisabledHover");
        Observe("final",expected,managed,true);
    }
}
