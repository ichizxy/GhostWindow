using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;

public sealed partial class PreviewPattern
{
    public sealed class TrayDesktop
    {
        [DllImport("user32")] static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
        [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr hwnd);
        [DllImport("user32")] static extern int GetWindowLongW(IntPtr hwnd, int index);
        [DllImport("user32")] static extern int SetWindowLongW(IntPtr hwnd, int index, int value);
        [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr hwnd,
            int attribute, out Rect rect, int length);
        [DllImport("user32")] static extern bool ClientToScreen(IntPtr hwnd, ref Point pt);
        [DllImport("user32", CharSet = CharSet.Unicode, EntryPoint = "SendMessageTimeoutW")]
        static extern IntPtr FindString(IntPtr hwnd, uint msg, IntPtr w, string title,
            uint flags, uint timeout, out IntPtr result);
        [DllImport("user32", EntryPoint = "SendMessageTimeoutW")]
        static extern IntPtr ItemRect(IntPtr hwnd, uint msg, IntPtr w, out Rect rect,
            uint flags, uint timeout, out IntPtr result);
        [DllImport("user32")] static extern int GetMenuItemCount(IntPtr menu);
        [DllImport("user32", CharSet = CharSet.Unicode)]
        static extern int GetMenuString(IntPtr menu, uint index, StringBuilder text, int limit, uint flags);
        [DllImport("user32")] static extern IntPtr GetSubMenu(IntPtr menu, int index);
        [DllImport("shell32")] static extern int Shell_NotifyIconGetRect(ref IconId id, out Rect bounds);

        [StructLayout(LayoutKind.Sequential)]
        struct IconId { public int size; public IntPtr hwnd; public uint id; public Guid guid; }

        readonly Process tray;
        readonly IntPtr picker, list;

        public TrayDesktop(Process process)
        {
            tray = process;
            picker = FindOwned("GhostWindow.TrayPicker", true, 8000);
            list = Control(101);
        }

        IntPtr FindOwned(string cls, bool visible, int timeout)
        {
            var timer = Stopwatch.StartNew();
            do {
                Pump(30);
                IntPtr h = IntPtr.Zero;
                while ((h = FindWindowEx(IntPtr.Zero, h, cls, null)) != IntPtr.Zero)
                    if (Owns(tray, h) && (!visible || IsWindowVisible(h))) return h;
            } while (!tray.HasExited && timer.ElapsedMilliseconds < timeout);
            throw new InvalidOperationException("Missing owned window: " + cls);
        }

        IntPtr Control(int id)
        {
            Check(Owns(tray, picker), "Wrong picker owner");
            var h = GetDlgItem(picker, id);
            Check(Owns(tray, h), "Missing picker control " + id);
            return h;
        }

        IntPtr Query(IntPtr h, uint msg)
        {
            IntPtr result;
            Check(Owns(tray, h), "Wrong query owner");
            Check(SendMessageTimeout(h, msg, IntPtr.Zero, IntPtr.Zero, 2, 1500,
                out result) != IntPtr.Zero, "Query timed out: " + msg);
            return result;
        }

        void Post(IntPtr h, uint msg, int w, int l)
        {
            Check(Owns(tray, h) && PostMessage(h, msg, new IntPtr(w), new IntPtr(l)), "Post " + msg);
        }

        public void Visible(bool expected)
        {
            var timer = Stopwatch.StartNew();
            do {
                Pump(40);
                Check(Owns(tray, picker), "Picker disappeared");
                if (IsWindowVisible(picker) == expected) return;
            } while (timer.ElapsedMilliseconds < 5000);
            throw new InvalidOperationException("Expected picker visible: " + expected);
        }

        public void Registered(bool expected)
        {
            var id = new IconId { size = Marshal.SizeOf(typeof(IconId)), hwnd = picker, id = 1 };
            var timer = Stopwatch.StartNew();
            do {
                Pump(50);
                Rect r;
                int hr = Shell_NotifyIconGetRect(ref id, out r);
                if (expected ? hr >= 0 && r.Right > r.Left && r.Bottom > r.Top : hr < 0) return;
            } while (timer.ElapsedMilliseconds < 4000);
            throw new InvalidOperationException("Expected shell icon registration: " + expected);
        }

        // NOTIFYICON_VERSION_4: route the shell callback to our process only.
        void Notify(int code)
        {
            var work = System.Windows.Forms.Screen.PrimaryScreen.WorkingArea;
            Post(picker, 0x8001, ((work.Top + 60) << 16) | ((work.Left + 60) & 65535), 0x10000 | code);
        }

        public void Recall() { Notify(0x400); Visible(true); }
        public void Cancel() { Post(picker, 0x10, 0, 0); Visible(false); }

        public void Only(string title)
        {
            Check(Query(list, 0x18b).ToInt32() == 1 && Row(title) == 0,
                "Expected exactly one available source");
        }

        int Row(string title)
        {
            IntPtr index;
            Check(Owns(tray, list), "Wrong list owner");
            Check(FindString(list, 0x1a2, new IntPtr(-1), title, 2, 1500,
                out index) != IntPtr.Zero && index.ToInt32() >= 0, "Fixture not in picker");
            return index.ToInt32();
        }

        public void Choose(string title, bool park)
        {
            Visible(true);
            int index = Row(title);
            Send(tray, list, 0x186, index, 0); // LB_SETCURSEL does not notify the parent.
            IntPtr result;
            Check(Owns(tray, picker) && Owns(tray, list), "Invalid selection owner");
            Check(SendMessageTimeout(picker, 0x111, new IntPtr(0x10000 | 101), list, 2, 1500,
                out result) != IntPtr.Zero, "LBN_SELCHANGE");
            var box = Control(102);
            if ((Query(box, 0xf0).ToInt32() == 1) != park) Send(tray, box, 0xf5, 0, 0);
            Check(Query(box, 0xf0).ToInt32() == (park ? 1 : 0) &&
                Query(list, 0x188).ToInt32() == index && Row(title) == index, "Wrong selection");
        }

        public void Create(bool crop)
        {
            IntPtr button = Control(crop ? 103 : 104);
            Check(IsWindowVisible(button) && IsWindowEnabled(button), "Create unavailable");
            Post(button, 0xf5, 0, 0); // BM_CLICK
            Visible(false);
        }

        // DWM thumbnails are absent in PrintWindow. Use the visible frame,
        // without invisible resize borders or shadows. Reject all covering
        // top-level HWNDs before and after, and mask the rounded corners.
        Rectangle Frame(out IntPtr blocker)
        {
            Rect r;
            Check(Owns(tray, picker) && IsWindowVisible(picker), "Picker lost");
            Check(DwmGetWindowAttribute(picker, 9, out r, 16) >= 0, "Picker geometry");
            var area = Rectangle.FromLTRB(r.Left, r.Top, r.Right, r.Bottom);
            Check(System.Windows.Forms.Screen.FromHandle(picker).Bounds.Contains(area), "Picker clipped");
            int visited = 0;
            for (IntPtr h = GetTopWindow(IntPtr.Zero); h != picker; h = GetWindow(h, 2)) {
                Check(h != IntPtr.Zero && ++visited < 4096 && IsWindow(h), "Uncertain picker Z order");
                if (IsWindowVisible(h) && Area(h).IntersectsWith(area)) {
                    blocker = h;
                    return Rectangle.Empty;
                }
            }
            blocker = IntPtr.Zero;
            return area;
        }

        static bool Topmost(IntPtr h) { return (GetWindowLongW(h, -20) & 8) != 0; }

        public static void ShowBacking(ParkDesktop backing)
        {
            // ShowWithoutActivation only affects Show(). Keep the backing out
            // of foreground selection when the picker or Color Tiles closes.
            const int exStyle = -20, noActivate = 0x08000000;
            var h = backing.Handle;
            SetWindowLongW(h, exStyle, GetWindowLongW(h, exStyle) | noActivate);
            backing.Show();
            Check(backing.Handle == h && (GetWindowLongW(h, exStyle) & noActivate) != 0,
                "Backing can activate");
        }

        string Category(IntPtr h)
        {
            int pid;
            Check(GetWindowThreadProcessId(h, out pid) != 0, "Unknown blocker");
            using (var self = Process.GetCurrentProcess()) {
                string who = pid == self.Id ? "fixture" : pid == tray.Id ? "tray" : "external";
                return who + (Topmost(h) ? "-topmost" : "-normal");
            }
        }

        void SetPickerTopmost(bool value)
        {
            // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER.
            Check(Owns(tray, picker) && IsWindowVisible(picker) &&
                SetWindowPos(picker, new IntPtr(value ? -1 : -2), 0, 0, 0, 0, 0x213) &&
                Topmost(picker) == value, "Cannot change picker topmost state");
        }

        Rectangle WaitForFrame()
        {
            var timer = Stopwatch.StartNew();
            IntPtr blocker;
            do {
                var area = Frame(out blocker);
                if (!area.IsEmpty) return area;
                Pump(120);
            } while (timer.ElapsedMilliseconds < 6000);
            throw new InvalidOperationException("Picker obscured for 6 seconds: " + Category(blocker));
        }

        void CheckRows(string pattern, string board)
        {
            Check(Query(list, 0x18b).ToInt32() == 2 && Row(pattern) != Row(board), "Fixture rows only");
        }

        // Both rows must show their own content. A solid placeholder, swapped
        // thumbnails or a single shared static icon should all fail this check.
        bool Thumbnail(Bitmap image, Rectangle area, string title, bool pattern)
        {
            Rect item;
            IntPtr result;
            int index = Row(title);
            // LB_ERR denotes failure. A visible item can return a positive value.
            Check(ItemRect(list, 0x198, new IntPtr(index), out item, 2, 1500,
                out result) != IntPtr.Zero && result.ToInt32() >= 0 &&
                item.Right > item.Left && item.Bottom > item.Top, "LB_GETITEMRECT");
            Point p = new Point(item.Left, item.Top);
            Check(ClientToScreen(list, ref p), "List position");
            int width = (int)(GetDpiForWindow(list) * 124 / 96);
            var counts = new int[4];
            for (int y = p.Y - area.Y; y < p.Y - area.Y + item.Bottom - item.Top; y += 2)
                for (int x = p.X - area.X; x < p.X - area.X + width; x += 2) {
                    Color c = image.GetPixel(x, y);
                    for (int i = 0; i < 4; i++) if (Near(c, Palette[i])) ++counts[i];
                }
            return counts[0] > 25 && counts[3] > 25 && (pattern
                ? counts[1] > 25 && counts[2] > 25 : counts[1] < 10 && counts[2] < 10);
        }

        // Even an unobscured picker may still be fading in over the user's
        // desktop. Keep a known opaque surface immediately behind it.
        sealed class ScreenGuard : System.Windows.Forms.Form
        {
            protected override bool ShowWithoutActivation { get { return true; } }
            public ScreenGuard(IntPtr picker, Rectangle area)
            {
                ShowInTaskbar = false;
                FormBorderStyle = System.Windows.Forms.FormBorderStyle.None;
                StartPosition = System.Windows.Forms.FormStartPosition.Manual;
                BackColor = Color.White;
                Bounds = area;
                Show();
                Check(SetWindowPos(Handle, picker, area.X, area.Y, area.Width, area.Height, 0x10),
                    "Cannot position backing");
                Refresh();
            }

            public void Verify(IntPtr picker, Rectangle area)
            {
                Check(IsWindowVisible(Handle) && Area(Handle).Contains(area), "Backing lost");
                int visited = 0;
                for (IntPtr h = GetWindow(picker, 2); h != Handle; h = GetWindow(h, 2)) {
                    Check(h != IntPtr.Zero && ++visited < 4096 && IsWindow(h), "Uncertain backing order");
                    Check(!IsWindowVisible(h) || !Area(h).IntersectsWith(area), "Backing obscured");
                }
            }
        }

        public string Evidence(string pattern, string board, string path)
        {
            Pump(600);
            CheckRows(pattern, board);
            IntPtr blocker;
            Frame(out blocker);
            bool raise = blocker != IntPtr.Zero && !Topmost(picker);
            string initial = blocker == IntPtr.Zero ? "none" : Category(blocker);
            try {
                if (raise) SetPickerTopmost(true);
                using (var backing = new ScreenGuard(picker, WaitForFrame())) {
                    Pump(600);
                    SavePicker(pattern, board, path, backing);
                }
                return initial;
            } finally {
                if (raise && Owns(tray, picker)) SetPickerTopmost(false);
            }
        }

        void SavePicker(string pattern, string board, string path, ScreenGuard backing)
        {
            var clock = Stopwatch.StartNew();
            do {
                Pump(150);
                var area = WaitForFrame();
                CheckRows(pattern, board);
                backing.Verify(picker, area);
                using (var b = new Bitmap(area.Width, area.Height, PixelFormat.Format24bppRgb)) {
                    using (var g = Graphics.FromImage(b)) {
                        g.CopyFromScreen(area.Location, Point.Empty, area.Size, CopyPixelOperation.SourceCopy);
                        // Exclude rounded corners that can reveal the desktop.
                        int edge = (int)Math.Ceiling(GetDpiForWindow(picker) * 9.0 / 96);
                        foreach (int x in new[] { 0, area.Width - edge })
                            foreach (int y in new[] { 0, area.Height - edge })
                                g.FillRectangle(Brushes.White, x, y, edge, edge);
                    }
                    IntPtr blocker;
                    Check(area == Frame(out blocker), "Picker moved");
                    backing.Verify(picker, area);
                    CheckRows(pattern, board);
                    if (clock.ElapsedMilliseconds >= 4000)
                        b.Save(path + ".diagnostic.png", ImageFormat.Png);
                    if (Thumbnail(b, area, pattern, true) && Thumbnail(b, area, board, false)) {
                        b.Save(path, ImageFormat.Png);
                        return;
                    }
                }
            } while (clock.ElapsedMilliseconds < 4000);
            throw new InvalidOperationException("Missing or incorrect live thumbnails");
        }

        static string Label(IntPtr menu, int index)
        {
            var text = new StringBuilder(512);
            GetMenuString(menu, (uint)index, text, text.Capacity, 0x400);
            return text.ToString();
        }

        // Inspect the real native popup and use its keyboard navigation. Do
        // not fake a WM_COMMAND, or send keyboard input to the desktop.
        public void Menu(string source, string key, bool fromPicker)
        {
            if (fromPicker) {
                Visible(true);
                IntPtr manage = Control(106);
                var clock = Stopwatch.StartNew();
                while (true) {
                    Pump(100);
                    Check(Owns(tray, manage), "Manage button lost");
                    Rectangle r = Area(manage);
                    var center = new Point(r.Left + r.Width / 2, r.Top + r.Height / 2);
                    if (IsWindowVisible(manage) && IsWindowEnabled(manage) &&
                        WindowFromPoint(center) == manage) break;
                    Check(clock.ElapsedMilliseconds < 4000, "Manage button unavailable or obscured");
                }
                Post(manage, 0xf5, 0, 0); // BM_CLICK, not a tray callback
            } else {
                Notify(0x7b);
            }
            IntPtr popup = FindOwned("#32768", true, 4000);
            IntPtr menu = Query(popup, 0x1e1); // MN_GETHMENU
            if (source != null && source.Length != 0) {
                IntPtr sub = IntPtr.Zero;
                for (int i = 0; i < GetMenuItemCount(menu); ++i) {
                    string item = Label(menu, i);
                    if (item.StartsWith(source, StringComparison.Ordinal)) {
                        sub = GetSubMenu(menu, i);
                        break;
                    }
                }
                Check(sub != IntPtr.Zero, "Source submenu missing");
                // Each fixture title has a unique initial, distinct from all root shortcuts.
                Post(picker, 0x102, source[0], 1);
                Pump(250);
                menu = Query(FindOwned("#32768", true, 2000), 0x1e1);
                Check(menu == sub, "Source submenu did not open");
            }
            bool found = false;
            for (int i = 0; i < GetMenuItemCount(menu); ++i)
                if (Label(menu, i).Contains("&" + key)) found = true;
            Check(found, "Missing menu accelerator " + key);
            Post(picker, 0x102, key[0], 1); // WM_CHAR
            Pump(200);
            Check(!Owns(tray, popup) || !IsWindowVisible(popup), "Popup still open");
        }
    }
}
