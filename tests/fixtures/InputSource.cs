using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public sealed partial class PreviewPattern
{
    public sealed class InputSource : Form
    {
        // Distinct child HWNDs. Do not let native click tracking move focus or capture
        // the desktop pointer. Character insertion and editing use the real EDIT proc.
        sealed class Editor : TextBox
        {
            protected override void WndProc(ref Message m)
            {
                var root = Parent as InputSource;
                if (root != null && root.Pointer(this, m)) return;
                base.WndProc(ref m);
            }
        }

        sealed class Pad : Control
        {
            Point? marker;
            protected override void WndProc(ref Message m)
            {
                if (m.Msg == 0x201) {
                    marker = Coordinates(m);
                    Invalidate();
                }
                var root = Parent as InputSource;
                if (root != null && root.Pointer(this, m)) return;
                base.WndProc(ref m);
            }

            protected override void OnPaint(PaintEventArgs e)
            {
                if (!marker.HasValue) return;
                Point p = marker.Value;
                e.Graphics.FillEllipse(Brushes.White, p.X - 16, p.Y - 16, 32, 32);
                e.Graphics.DrawEllipse(Pens.White, p.X - 22, p.Y - 22, 44, 44);
            }
        }

        protected override bool ShowWithoutActivation { get { return true; } }

        public InputSource(bool frame)
        {
            var work = Screen.PrimaryScreen.WorkingArea;
            Check(work.Width >= 960 && work.Height >= 540, "Need primary work area 960 x 540");
            Text = "Ghost Input Fixture";
            StartPosition = FormStartPosition.Manual;
            Location = new Point(work.Left + 32, work.Top + 32);
            FormBorderStyle = frame ? FormBorderStyle.Sizable : FormBorderStyle.None;
            AutoScaleMode = AutoScaleMode.None;
            ClientSize = new Size(640, 360);
            BackColor = Color.FromArgb(35, 45, 60);
            Name = "root";
            AddPair("A", 16, 28, 288, Palette[0]);
            AddPair("B", 352, 52, 240, Palette[3]);
        }

        void AddPair(string name, int x, int y, int side, Color color)
        {
            Controls.Add(new Pad { Name = name, BackColor = color,
                Bounds = new Rectangle(x + 16, y + 16, side - 32, 152) });
            Controls.Add(new Editor { Name = name + "Edit", Multiline = true, BorderStyle = BorderStyle.None,
                ShortcutsEnabled = false, Bounds = new Rectangle(x + 16, y + 184, side - 32, 40) });
        }

        [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr hwnd, int attribute,
            out Rect bounds, int length);

        public Point ClientOffset()
        {
            Rect frame;
            Check(DwmGetWindowAttribute(Handle, 9, out frame, 16) >= 0, "DWMWA_EXTENDED_FRAME_BOUNDS");
            var p = PointToScreen(Point.Empty);
            return new Point(p.X - frame.Left, p.Y - frame.Top);
        }

        readonly List<string> events = new List<string>();
        public string LastMove { get; private set; }

        protected override void WndProc(ref Message m)
        {
            if (Pointer(this, m)) return;
            base.WndProc(ref m);
        }

        static Point Coordinates(Message m)
        {
            long p = m.LParam.ToInt64();
            return new Point((short)p, (short)(p >> 16));
        }

        bool Pointer(Control target, Message m)
        {
            if (m.Msg < 0x200 || m.Msg > 0x20e) return false;
            var pt = Coordinates(m);
            if (m.Msg == 0x20a) pt = target.PointToClient(pt);
            string entry = String.Format("{0}:{1:X}:{2}:{3},{4}",
                target.Name, m.Msg, m.WParam.ToInt64(), pt.X, pt.Y);
            if (m.Msg == 0x200 && m.WParam == IntPtr.Zero) LastMove = entry;
            else events.Add(entry);
            return true;
        }

        public string ReadEvents()
        {
            Pump(100);
            var result = String.Join(" ", events);
            events.Clear();
            return result;
        }

        public bool HasText(string a, string b)
        {
            return Controls["AEdit"].Text == a && Controls["BEdit"].Text == b;
        }

        public static void MessageTo(Process child, IntPtr view, uint msg, int w, int l)
        {
            Send(child, view, msg, w, l);
        }

        public static void MouseTo(Process child, IntPtr view, uint msg, int w, int x, int y)
        {
            if (msg == 0x20a) {
                var r = Area(view);
                x += r.X;
                y += r.Y;
            }
            Send(child, view, msg, w, (y << 16) | (x & 65535));
        }

        // Discovery is in z-order. Identify the crop by its actual rendered color.
        public string Identify(Process child, IntPtr view, Rectangle bounds)
        {
            var p = new Point(bounds.Left + bounds.Width / 2, bounds.Top + bounds.Height / 2);
            GuardPoint(child, view, bounds, p);
            using (var b = new Bitmap(1, 1)) {
                using (var g = Graphics.FromImage(b))
                    g.CopyFromScreen(p, Point.Empty, b.Size, CopyPixelOperation.SourceCopy);
                GuardPoint(child, view, bounds, p);
                foreach (string name in new[] { "A", "B" })
                    if (Near(b.GetPixel(0, 0), Controls[name].BackColor)) return name;
            }
            throw new InvalidOperationException("Cannot identify pad at preview center");
        }

        // DComp is not reliably printable. Read only a guarded area inside the
        // clicked pad, never the edit field. Require the actual post-click frame.
        public void Evidence(Process child, IntPtr view, Rectangle bounds, string name, Point click, string path)
        {
            Control pad = Controls[name];
            using (var source = new Bitmap(pad.Width, pad.Height)) {
                pad.DrawToBitmap(source, pad.ClientRectangle);
                source.Save(path + "-source.png", ImageFormat.Png);
            }
            var p = new Point(bounds.Left + click.X, bounds.Top + click.Y);
            var roi = new Rectangle(p.X - 48, p.Y - 48, 96, 96);
            Check(bounds.Contains(roi), "Proof outside preview");
            var clock = Stopwatch.StartNew();
            using (var image = new Bitmap(96, 96, PixelFormat.Format24bppRgb))
            using (var g = Graphics.FromImage(image)) {
                do {
                    Pump(20);
                    GuardPoint(child, view, bounds, p, roi);
                    g.CopyFromScreen(roi.Location, Point.Empty, roi.Size, CopyPixelOperation.SourceCopy);
                    GuardPoint(child, view, bounds, p, roi);
                    if (Near(image.GetPixel(48, 48), Color.White) &&
                        Near(image.GetPixel(8, 8), pad.BackColor) &&
                        Near(image.GetPixel(88, 88), pad.BackColor)) {
                        image.Save(path + "-preview.png", ImageFormat.Png);
                        return;
                    }
                } while (clock.ElapsedMilliseconds < 3000);
            }
            throw new InvalidOperationException("No click marker: " + path);
        }
    }
}
