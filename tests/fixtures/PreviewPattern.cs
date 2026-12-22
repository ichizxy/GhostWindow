using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

// Built in memory by preview.ps1 on a dedicated Windows PowerShell STA.
public sealed partial class PreviewPattern : Form
{
    private static readonly Color[] Palette = {
        Color.FromArgb(223, 57, 94), Color.FromArgb(246, 181, 38),
        Color.FromArgb(19, 185, 156), Color.FromArgb(83, 71, 192)
    };
    private int phase;
    public int Layouts { get; private set; }
    public int MarkerSlot { get { return phase % 40; } }
    public bool PixelTargets { get; set; }

    public PreviewPattern()
    {
        Text = "Ghost Preview Fixture";
        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        AutoScaleMode = AutoScaleMode.None;
        DoubleBuffered = true;
        var area = Screen.PrimaryScreen.WorkingArea;
        Bounds = new Rectangle(area.Left + 32, area.Top + 32, 640, 360);
        ResizeRedraw = true;
    }

    protected override bool ShowWithoutActivation { get { return true; } }

    protected override void OnLayout(LayoutEventArgs e)
    {
        ++Layouts;
        base.OnLayout(e);
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        int w = ClientSize.Width / 2, h = ClientSize.Height / 2;
        for (int i = 0; i < 4; i++)
            using (var brush = new SolidBrush(Palette[i]))
                e.Graphics.FillRectangle(brush, (i % 2) * w, (i / 2) * h, w + 1, h + 1);
        int r = Math.Min(w, h) / 3;
        e.Graphics.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
        e.Graphics.FillEllipse(Brushes.White, w - r, h - r, 2 * r, 2 * r);
        r = r * 4 / 5;
        e.Graphics.FillEllipse((phase & 1) == 0 ? Brushes.Black : Brushes.White,
            w - r, h - r, 2 * r, 2 * r);
        e.Graphics.FillRectangle(Brushes.White, MarkerSlot * w / 20, h * 9 / 5, w / 20, 6);
        if (PixelTargets) {
            // High contrast against all neighbours: linear sampling must stay inside the crop.
            e.Graphics.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.None;
            e.Graphics.FillRectangle(Brushes.Cyan, 0, 0, 1, 1);
            e.Graphics.FillRectangle(Brushes.Blue, Width - 1, 0, 1, 1);
            e.Graphics.FillRectangle(Brushes.Red, 0, Height - 1, 1, 1);
            e.Graphics.FillRectangle(Brushes.Lime, Width - 1, Height - 1, 1, 1);
            e.Graphics.FillRectangle(Brushes.White, 510, 92, 1, 1);
        }
    }

    public void Advance()
    {
        ++phase;
        Refresh();
    }

    public void MoveMarker()
    {
        phase += 2; // Move the marker without flashing the center.
        Refresh();
    }

    public int Animate(int milliseconds)
    {
        var timer = Stopwatch.StartNew();
        int updates = 0;
        do {
            MoveMarker();
            ++updates;
            Pump(15);
        } while (timer.ElapsedMilliseconds < milliseconds);
        return updates;
    }

    public static int RefreshHz()
    {
        using (var g = Graphics.FromHwnd(IntPtr.Zero)) {
            IntPtr dc = g.GetHdc();
            try { return GetDeviceCaps(dc, 116); }
            finally { g.ReleaseHdc(dc); }
        }
    }

    [DllImport("gdi32")] private static extern int GetDeviceCaps(IntPtr dc, int index);
    public static void Pump(int milliseconds)
    {
        var timer = Stopwatch.StartNew();
        do {
            Application.DoEvents();
            Thread.Sleep(5);
        } while (timer.ElapsedMilliseconds < milliseconds);
    }

    [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32")] public static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32")] private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32")] private static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after,
        int x, int y, int width, int height, uint flags);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr w, IntPtr l,
        uint flags, uint timeout, out IntPtr result);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    private static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    private static void Check(bool ok, string action)
    {
        if (!ok) throw new InvalidOperationException(action);
    }

    private static bool Owns(Process process, IntPtr hwnd)
    {
        int id;
        return !process.HasExited && GetWindowThreadProcessId(hwnd, out id) != 0 && process.Id == id;
    }

    // PrintWindow is synchronous. Keep the deadline on a thread independent of the
    // STA, bound to the Process.Start handle (never reopen a potentially reused PID).
    public static IDisposable WatchChild(Process child, int milliseconds)
    {
        return new System.Threading.Timer(delegate {
            try { if (!child.HasExited) child.Kill(); }
            catch (InvalidOperationException) { } // Disposed or exited concurrently.
            catch (System.ComponentModel.Win32Exception) { } // Exited between calls.
        }, null, milliseconds, Timeout.Infinite);
    }

    // Enumeration is in z-order, not creation order. Correlate HWNDs with the
    // exit report instead of assuming that the first hit belongs to view 1.
    public static IntPtr[] FindPreviews(Process process, int count)
    {
        var timer = Stopwatch.StartNew();
        do {
            var found = Previews(process, false);
            if (found.Length == count) return found;
            Pump(20);
        } while (!process.HasExited && timer.ElapsedMilliseconds < 10000);
        throw new InvalidOperationException("Expected visible child previews: " + count);
    }

    private static IntPtr[] Previews(Process process, bool includeHidden)
    {
        var found = new List<IntPtr>();
        IntPtr hwnd = IntPtr.Zero;
        while ((hwnd = FindWindowEx(IntPtr.Zero, hwnd, "GhostWindow.Preview", "\u5e7d\u7075\u7a97\u53e3")) != IntPtr.Zero)
            if (Owns(process, hwnd) && (includeHidden || IsWindowVisible(hwnd))) found.Add(hwnd);
        return found.ToArray();
    }

    public static Rectangle Area(IntPtr hwnd)
    {
        Rect r;
        Check(GetWindowRect(hwnd, out r), "GetWindowRect");
        return Rectangle.FromLTRB(r.Left, r.Top, r.Right, r.Bottom);
    }

    public static void MovePreview(Process process, IntPtr hwnd, Rectangle target)
    {
        Check(Owns(process, hwnd), "Preview owner changed");
        // No z-order or focus change; do not block our source window on another UI thread.
        Check(SetWindowPos(hwnd, IntPtr.Zero, target.X, target.Y, target.Width, target.Height,
            0x4000 | 0x14), "SetWindowPos");
        Pump(250);
    }

    public static void CheckHandles(Process process, IntPtr hwnd)
    {
        CheckHandles(process, hwnd, false);
    }

    public static void CheckHandles(Process process, IntPtr hwnd, bool editing)
    {
        var bounds = Area(hwnd);
        int[] hits = { 13, 12, 14, 10, 2, 11, 16, 15, 17 };
        int i = 0;
        foreach (int y in new[] { bounds.Top + 2, bounds.Top + bounds.Height / 2, bounds.Bottom - 3 })
            foreach (int x in new[] { bounds.Left + 2, bounds.Left + bounds.Width / 2, bounds.Right - 3 }) {
                Check(Owns(process, hwnd), "Preview owner changed");
                IntPtr hit;
                Check(SendMessageTimeout(hwnd, 0x84, IntPtr.Zero, new IntPtr((y << 16) | (x & 65535)),
                      2, 1000, out hit) != IntPtr.Zero, "WM_NCHITTEST timeout");
                Check(hit.ToInt32() == (editing ? 1 : hits[i++]), "Unexpected WM_NCHITTEST: " + hit);
            }
    }

    public static void ClosePreview(Process process, IntPtr hwnd)
    {
        Check(Owns(process, hwnd) && PostMessage(hwnd, 0x10, IntPtr.Zero, IntPtr.Zero), "WM_CLOSE");
    }

    // Target the child's WndProc directly. Never move the cursor, change focus or use SendInput.
    private static void Send(Process child, IntPtr hwnd, uint msg, int wp, int lp)
    {
        IntPtr result;
        Check(Owns(child, hwnd) && SendMessageTimeout(hwnd, msg, new IntPtr(wp), new IntPtr(lp),
            2, 1000, out result) != IntPtr.Zero, "Preview input timeout: " + msg);
    }

    public static void Key(Process child, IntPtr hwnd, Keys key)
    {
        Send(child, hwnd, 0x100, (int)key, 1);
    }

    public static void Duplicate(Process child, IntPtr hwnd)
    {
        Send(child, hwnd, 0x111, 4, 0); // WM_COMMAND: same action as the menu and Ctrl+N.
    }

    public static bool Editing(Process child, IntPtr hwnd)
    {
        var r = Area(hwnd);
        int center = ((r.Top + r.Height / 2) << 16) | ((r.Left + r.Width / 2) & 65535);
        IntPtr hit;
        Check(Owns(child, hwnd), "Preview owner changed");
        Check(SendMessageTimeout(hwnd, 0x84, IntPtr.Zero, new IntPtr(center),
            2, 1000, out hit) != IntPtr.Zero, "WM_NCHITTEST timeout");
        return hit.ToInt32() == 1; // HTCLIENT, not HTCAPTION.
    }

    public static void Drag(Process child, IntPtr hwnd, int x, int y, int toX, int toY)
    {
        Send(child, hwnd, 0x201, 1, (y << 16) | (x & 65535));
        Send(child, hwnd, 0x200, 1, (toY << 16) | (toX & 65535));
    }

    public static void Release(Process child, IntPtr hwnd, int x, int y)
    {
        Send(child, hwnd, 0x202, 0, (y << 16) | (x & 65535));
    }

    [DllImport("user32")] private static extern IntPtr GetTopWindow(IntPtr parent);
    [DllImport("user32")] private static extern IntPtr GetWindow(IntPtr hwnd, uint command);
    [DllImport("user32")] private static extern IntPtr WindowFromPoint(Point pt);
    [DllImport("user32")] private static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32")] private static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("gdi32")] private static extern uint GetPixel(IntPtr dc, int x, int y);

    // Hit testing alone can skip disabled or click-through windows above the probe.
    private static void GuardPoint(Process child, IntPtr hwnd, Rectangle target, Point pt,
        Rectangle? region = null, Process other = null)
    {
        int visited = 0;
        var probe = region ?? new Rectangle(pt, new Size(1, 1));
        for (IntPtr h = GetTopWindow(IntPtr.Zero); h != hwnd; h = GetWindow(h, 2)) { // GW_HWNDNEXT
            Check(h != IntPtr.Zero && ++visited < 4096 && IsWindow(h), "Uncertain Z order");
            if (!IsWindowVisible(h)) continue;
            var area = Area(h);
            if (area.IntersectsWith(probe))
                throw new InvalidOperationException("Probe " + probe + " obscured by " + area +
                    ", fixture=" + (Owns(child, h) || (other != null && Owns(other, h))));
        }
        Check(Owns(child, hwnd) && IsWindowVisible(hwnd) && Area(hwnd) == target
            && WindowFromPoint(pt) == hwnd, "Preview moved, obscured or lost");
    }

    // DComp may not appear in PrintWindow. Read just one visible pixel, never save its value.
    public static void VerifyPoint(Process child, IntPtr hwnd, Rectangle target, int x, int y, Color expected)
    {
        var pt = new Point(target.X + x, target.Y + y);
        Check(target.Contains(pt), "Probe outside preview");
        var timer = Stopwatch.StartNew();
        do {
            Pump(20);
            GuardPoint(child, hwnd, target, pt);
            IntPtr dc = GetDC(IntPtr.Zero);
            Check(dc != IntPtr.Zero, "GetDC");
            uint pixel;
            try { pixel = GetPixel(dc, pt.X, pt.Y); }
            finally { ReleaseDC(IntPtr.Zero, dc); }
            GuardPoint(child, hwnd, target, pt);
            Check(pixel != uint.MaxValue, "GetPixel");
            if (Math.Abs((int)(pixel & 255) - expected.R) < 10 &&
                Math.Abs((int)((pixel >> 8) & 255) - expected.G) < 10 &&
                Math.Abs((int)((pixel >> 16) & 255) - expected.B) < 10) return;
        } while (timer.ElapsedMilliseconds < 3000);
        throw new InvalidOperationException("Visible pixel mismatch at " + x + "," + y);
    }

    private static bool Near(Color actual, Color expected)
    {
        return Math.Abs(actual.R - expected.R) < 35 && Math.Abs(actual.G - expected.G) < 35
            && Math.Abs(actual.B - expected.B) < 35;
    }

    // Sample the actual window, never the desktop. The expected geometry comes from the
    // fixture, not the product. Check both sides of all four content/letterbox boundaries.
    private bool Matches(Bitmap image, bool checkMotion)
    {
        int w = image.Width, h = image.Height;
        double scale = Math.Min((double)w / Width, (double)h / Height);
        int dx = (int)Math.Round((w - Width * scale) / 2);
        int dy = (int)Math.Round((h - Height * scale) / 2);
        int x = w / 4 + dx / 2, y = h / 4 + dy / 2;
        if (!Near(image.GetPixel(w / 2, h / 2), (phase & 1) == 0 ? Color.Black : Color.White))
            return false;
        if (checkMotion) {
            int row = dy + (int)((Height * 0.9 + 3) * scale);
            for (int slot = 0; slot < 40; ++slot) {
                int col = dx + (int)((slot + 0.5) * Width * scale / 40);
                var expected = slot == MarkerSlot ? Color.White : Palette[slot < 20 ? 2 : 3];
                if (!Near(image.GetPixel(col, row), expected)) return false;
            }
        }
        for (int i = 0; i < 4; i++) {
            int px = (i % 2 == 0) ? x : w - 1 - x, py = (i < 2) ? y : h - 1 - y;
            if (!Near(image.GetPixel(px, py), Palette[i])) return false;
        }
        const int d = 4;
        return Near(image.GetPixel(dx + d, y), Palette[0]) && Near(image.GetPixel(w - 1 - dx - d, y), Palette[1])
            && Near(image.GetPixel(x, dy + d), Palette[0]) && Near(image.GetPixel(x, h - 1 - dy - d), Palette[2])
            && (dx < d || (Near(image.GetPixel(dx - d, y), Color.Black)
                          && Near(image.GetPixel(w - 1 - dx + d, y), Color.Black)))
            && (dy < d || (Near(image.GetPixel(x, dy - d), Color.Black)
                          && Near(image.GetPixel(x, h - 1 - dy + d), Color.Black)));
    }

    public void Verify(Process process, IntPtr hwnd, string file, bool checkMotion)
    {
        VerifyImage(process, hwnd, file, image => Matches(image, checkMotion));
    }

    public void VerifyCrop(Process process, IntPtr hwnd, string file, Rectangle crop)
    {
        using (var pattern = new Bitmap(Width, Height)) {
            DrawToBitmap(pattern, ClientRectangle);
            VerifyImage(process, hwnd, file, image => MatchesCrop(image, pattern, crop));
        }
    }

    private static bool MatchesCrop(Bitmap image, Bitmap pattern, Rectangle crop)
    {
        int w = image.Width, h = image.Height;
        if (crop.IsEmpty || crop.Size == new Size(1, 1)) {
            // Every pixel, including the extreme edges and black bars.
            int side = Math.Min(w, h);
            var square = new Rectangle((w - side) / 2, (h - side) / 2, side, side);
            Color pixel = crop.IsEmpty ? Color.Black : pattern.GetPixel(crop.X, crop.Y);
            for (int y = 0; y < h; ++y)
                for (int x = 0; x < w; ++x) {
                    Color a = image.GetPixel(x, y), b = square.Contains(x, y) ? pixel : Color.Black;
                    if (Math.Abs(a.R - b.R) > 8 || Math.Abs(a.G - b.G) > 8 || Math.Abs(a.B - b.B) > 8)
                        return false;
                }
            return true;
        }

        double scale = Math.Min((double)w / crop.Width, (double)h / crop.Height);
        int cw = (int)Math.Round(scale * crop.Width, MidpointRounding.AwayFromZero);
        int ch = (int)Math.Round(scale * crop.Height, MidpointRounding.AwayFromZero);
        int dx = (w - cw) / 2, dy = (h - ch) / 2;
        // Probe the centre, four corners and both sides of each letterbox boundary.
        foreach (int y in new[] { dy - 1, dy + 3, dy + ch / 2, dy + ch - 4, dy + ch })
            foreach (int x in new[] { dx - 1, dx + 3, dx + cw / 2, dx + cw - 4, dx + cw }) {
                if (x < 0 || x >= w || y < 0 || y >= h) continue;
                if ((x == dx + cw / 2) != (y == dy + ch / 2)) continue; // quadrant seams
                Color expected = Color.Black;
                if (x >= dx && x < dx + cw && y >= dy && y < dy + ch) {
                    int sx = crop.X + (int)((x - dx + 0.5) * crop.Width / cw);
                    int sy = crop.Y + (int)((y - dy + 0.5) * crop.Height / ch);
                    expected = pattern.GetPixel(sx, sy);
                }
                if (!Near(image.GetPixel(x, y), expected)) return false;
            }
        return true;
    }

    public void VerifyMask(Process process, IntPtr hwnd, string file, Rectangle outline)
    {
        // These drafts span all four quadrants. A clipped side can end at the letterbox.
        VerifyImage(process, hwnd, file, image => {
            double scale = Math.Min((double)image.Width / Width, (double)image.Height / Height);
            int dx = (int)((image.Width - Width * scale) / 2);
            int dy = (int)((image.Height - Height * scale) / 2);
            var content = new Rectangle(dx, dy, (int)(Width * scale), (int)(Height * scale));
            for (int i = 0; i < 4; ++i) {
                int x = i % 2 == 0 ? outline.Left + 20 : outline.Right - 20;
                int y = i < 2 ? outline.Top + 20 : outline.Bottom - 20;
                if (!Near(image.GetPixel(x, y), Palette[i])) return false;
                int ox = i % 2 == 0 ? outline.Left - 10 : outline.Right + 10;
                int oy = i < 2 ? outline.Top - 10 : outline.Bottom + 10;
                foreach (Point probe in new[] { new Point(ox, y), new Point(x, oy) }) {
                    Color outer = image.GetPixel(probe.X, probe.Y);
                    if (content.Contains(probe)) {
                        float ratio = outer.GetBrightness() / Palette[i].GetBrightness();
                        if (ratio < 0.15 || ratio > 0.95) return false;
                    } else if (!Near(outer, Color.Black)) return false;
                }
            }
            return Near(image.GetPixel(dx > 0 ? 30 : image.Width / 2, dy > 0 ? 30 : image.Height / 2),
                        Color.Black);
        });
    }

    private static void VerifyImage(Process process, IntPtr hwnd, string file, Func<Bitmap, bool> matches)
    {
        var timer = Stopwatch.StartNew();
        do {
            Pump(20);
            Check(Owns(process, hwnd) && IsWindowVisible(hwnd), "Target no longer visible or owned");
            Rectangle bounds = Area(hwnd);
            using (var image = new Bitmap(bounds.Width, bounds.Height, PixelFormat.Format24bppRgb)) {
                using (var graphics = Graphics.FromImage(image)) {
                    IntPtr dc = graphics.GetHdc();
                    try { Check(PrintWindow(hwnd, dc, 3), "PrintWindow"); }
                    finally { graphics.ReleaseHdc(dc); }
                }
                Check(Owns(process, hwnd), "Target owner changed during PrintWindow");
                if (matches(image)) {
                    image.Save(file, ImageFormat.Png);
                    return;
                }
                if (timer.ElapsedMilliseconds > 3000) {
                    int x = image.Width / 4, y = image.Height / 4;
                    image.Save(file + ".mismatch.png", ImageFormat.Png);
                    throw new InvalidOperationException("Pattern mismatch: " + file + " " + bounds
                        + " first quadrant: " + image.GetPixel(x, y)
                        + " center: " + image.GetPixel(image.Width / 2, image.Height / 2));
                }
            }
        } while (true);
    }
}
