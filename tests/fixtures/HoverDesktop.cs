using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public sealed partial class PreviewPattern
{
    // Opaque backing for every probe, including the areas under hidden views.
    public sealed class HoverDesktop : Form
    {
        [DllImport("user32")] static extern bool GetCursorPos(out Point point);
        [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
        [DllImport("user32")] static extern bool GetLastInputInfo(ref LastInput data);
        [StructLayout(LayoutKind.Sequential)] struct LastInput { public uint Size, Tick; }

        readonly Process self = Process.GetCurrentProcess();
        readonly Point original;
        Point expected;
        uint last;
        bool interrupted;

        protected override bool ShowWithoutActivation { get { return true; } }

        public HoverDesktop()
        {
            var work = Screen.PrimaryScreen.WorkingArea;
            Check(work.Width >= 1060 && work.Height >= 650, "Need primary work area 1060 x 650");
            StartPosition = FormStartPosition.Manual;
            FormBorderStyle = FormBorderStyle.None;
            AutoScaleMode = AutoScaleMode.None;
            ShowInTaskbar = false;
            TopMost = true;
            BackColor = Color.FromArgb(36, 51, 70);
            Bounds = new Rectangle(work.Left, work.Top, 1060, 650);
            Check(GetCursorPos(out original), "GetCursorPos");
            expected = original;
            last = LastTick();
        }

        static uint LastTick()
        {
            var info = new LastInput { Size = 8 };
            Check(GetLastInputInfo(ref info), "GetLastInputInfo");
            return info.Tick;
        }

        bool Untouched()
        {
            Point pt;
            interrupted |= !GetCursorPos(out pt) || pt != expected || LastTick() != last ||
                MouseButtons != MouseButtons.None || ModifierKeys != Keys.None;
            return !interrupted;
        }

        public void Pause(int ms)
        {
            var clock = Stopwatch.StartNew();
            do {
                Check(Untouched(), "User input detected; cursor left alone");
                if (ms > 0) Pump(5);
            } while (clock.ElapsedMilliseconds < ms);
        }

        public bool RestorePointer()
        {
            try {
                return Untouched() && (original == expected || SetCursorPos(original.X, original.Y));
            } finally { self.Dispose(); }
        }

        public IntPtr[] Find(Process child, int count)
        {
            var clock = Stopwatch.StartNew();
            do {
                Pause(20);
                var found = Previews(child, true);
                if (found.Length == count) return found;
            } while (!child.HasExited && clock.ElapsedMilliseconds < 10000);
            throw new InvalidOperationException("Missing preview HWNDs");
        }

        public void PointAt(Point pt)
        {
            PointAt(pt, null, IntPtr.Zero, Rectangle.Empty);
        }

        public void PointAt(Point pt, Process child, IntPtr view, Rectangle bounds)
        {
            Check(Bounds.Contains(pt), "Outside test area");
            // Motion only: a click-through overlay need not obscure the input target.
            // Screen reads still require full Z-order checks in Expect.
            var hit = WindowFromPoint(pt);
            bool preview = child != null && bounds.Contains(pt) && hit == view;
            Check((preview || hit == Handle) && Owns(preview ? child : self, hit)
                && IsWindowVisible(hit) && Area(hit) == (preview ? bounds : Bounds)
                && WindowFromPoint(pt) == hit, "Pointer target moved, obscured or lost");
            Pause(0);
            Check(SetCursorPos(pt.X, pt.Y), "SetCursorPos");
            expected = pt;
            last = LastTick();
            Pause(0);
        }

        public void WaitHidden(Process child, IntPtr[] windows)
        {
            var clock = Stopwatch.StartNew();
            do {
                Pause(10);
                if (Array.TrueForAll(windows, h => Owns(child, h) && !IsWindowVisible(h))) return;
            } while (clock.ElapsedMilliseconds < 1400);
            throw new InvalidOperationException("Initial ghost still visible");
        }

        public void Expect(Process child, IntPtr view, Rectangle bounds, PreviewPattern source,
            bool visible, string png)
        {
            var clock = Stopwatch.StartNew();
            var owner = visible ? child : self;
            var hwnd = visible ? view : Handle;
            var target = visible ? bounds : Bounds;
            var pt = new Point(bounds.Left + bounds.Width / 2, bounds.Top + bounds.Height / 2);
            var center = !visible ? BackColor : ((source.phase & 1) == 0 ? Color.Black : Color.White);
            var corner = visible ? Palette[0] : BackColor;
            // The pointer enters near the lower right, outside the sampled center.
            var region = new Rectangle(pt.X - 48, pt.Y - 48, 96, 96);
            var other = visible ? self : child;
            string blocked = null;
            int samples = 0;
            Color actualCenter = Color.Empty, actualCorner = Color.Empty;
            Check(Bounds.Contains(bounds) && !source.Bounds.IntersectsWith(bounds), "Invalid probe layout");
            using (var image = new Bitmap(region.Width, region.Height, PixelFormat.Format24bppRgb))
            using (var g = Graphics.FromImage(image)) {
                do {
                    Pause(5);
                    Check(Owns(child, view) && Area(view) == bounds, "Lost or moved preview");
                    if (IsWindowVisible(view) != visible) continue;
                    // Recheck the whole region on both sides of the read. A transient
                    // Z-order change discards this sample, never the ownership checks.
                    try { GuardPoint(owner, hwnd, target, pt, region, other); }
                    catch (InvalidOperationException e) { blocked = e.Message; continue; }
                    g.CopyFromScreen(region.Location, Point.Empty, region.Size, CopyPixelOperation.SourceCopy);
                    try { GuardPoint(owner, hwnd, target, pt, region, other); }
                    catch (InvalidOperationException e) { blocked = e.Message; continue; }
                    blocked = null;
                    actualCenter = image.GetPixel(image.Width / 2, image.Height / 2);
                    actualCorner = image.GetPixel(8, 8);
                    ++samples;
                    if (!Near(actualCenter, center) || !Near(actualCorner, corner)) continue;
                    if (!String.IsNullOrEmpty(png)) image.Save(png, ImageFormat.Png);
                    return;
                } while (clock.ElapsedMilliseconds < 2000);
            }
            throw new InvalidOperationException("Expected " + (visible ? "pattern" : "background") +
                " at " + bounds + "; pointer=" + expected + ", visible=" + IsWindowVisible(view) +
                ", samples=" + samples + ", center=" + actualCenter + " vs " + center +
                ", corner=" + actualCorner + " vs " + corner + "; " + blocked);
        }
    }
}
