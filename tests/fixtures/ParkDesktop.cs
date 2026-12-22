using System;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public sealed partial class PreviewPattern
{
    // Distinct AppID prevents grouping with another PowerShell window. Search
    // only the fixture's button; a title match would depend on shell locale.
    public sealed class ParkDesktop : Form
    {
        [DllImport("shell32", CharSet=CharSet.Unicode)]
        static extern int SetCurrentProcessExplicitAppUserModelID(string id);
        [DllImport("user32")] static extern int GetWindowLongW(IntPtr hwnd, int index);
        [DllImport("user32")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32")] static extern bool GetLayeredWindowAttributes(
            IntPtr hwnd, out uint key, out byte alpha, out uint flags);

        public static readonly string AppId = "Ghost.Park.P" + Guid.NewGuid().ToString("N").Substring(0,16);

        public static void Initialize()
        {
            Marshal.ThrowExceptionForHR(SetCurrentProcessExplicitAppUserModelID(AppId));
        }

        // Use the native UIA client: .NET's legacy taskbar proxy on Windows 10
        // can omit AutomationId. Uncalled methods only reserve COM vtable slots.
        [ComImport, Guid("ff48dba4-60ef-4201-aa87-54103eef594e")]
        class Automation {}
        [ComImport, Guid("30cbe57d-d9d0-452a-ab13-7ac5ac4825ee"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IAutomation
        {
            void CompareElements(); void CompareRuntimeIds(); void GetRootElement();
            IElement ElementFromHandle(IntPtr h);
            void ElementFromPoint(); void GetFocusedElement(); void GetRootElementBuildCache();
            void ElementFromHandleBuildCache(); void ElementFromPointBuildCache(); void GetFocusedElementBuildCache();
            void CreateTreeWalker(); void ControlViewWalker(); void ContentViewWalker(); void RawViewWalker();
            void RawViewCondition(); void ControlViewCondition(); void ContentViewCondition();
            void CreateCacheRequest(); void CreateTrueCondition(); void CreateFalseCondition();
            ICondition CreatePropertyCondition(int property, [MarshalAs(UnmanagedType.Struct)] object value);
        }
        [ComImport, Guid("352ffba8-0973-437c-a61f-f64cafd81df9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface ICondition {}
        [ComImport, Guid("d22108aa-8ac5-49a5-837b-37bbb3d7591e"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IElement
        {
            void SetFocus(); void GetRuntimeId();
            IElement FindFirst(int scope, ICondition condition);
            void FindAll(); void FindFirstBuildCache(); void FindAllBuildCache(); void BuildUpdatedCache();
            [return: MarshalAs(UnmanagedType.Struct)] object GetCurrentPropertyValue(int id);
        }

        readonly IntPtr tray;
        readonly IAutomation client = (IAutomation)new Automation();
        readonly ICondition match, alternate;
        readonly Process self = Process.GetCurrentProcess();
        protected override bool ShowWithoutActivation { get { return true; } }

        public ParkDesktop()
        {
            tray = FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Shell_TrayWnd", null);
            Check(tray != IntPtr.Zero, "No primary taskbar");
            const int automationId = 30011;
            match = client.CreatePropertyCondition(automationId, AppId);
            alternate = client.CreatePropertyCondition(automationId, "Appid: " + AppId);
            ShowInTaskbar = false;
            StartPosition = FormStartPosition.Manual;
            FormBorderStyle = FormBorderStyle.None;
            AutoScaleMode = AutoScaleMode.None;
            BackColor = Color.FromArgb(36, 208, 145);
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing) self.Dispose();
            base.Dispose(disposing);
        }

        public bool Button()
        {
            Check(FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Shell_TrayWnd", null) == tray,
                "Primary taskbar changed");
            var shell = client.ElementFromHandle(tray);
            const int descendants = 4;
            var button = shell.FindFirst(descendants, match) ?? shell.FindFirst(descendants, alternate);
            if (button == null) return false;
            const int controlType = 30003, buttonType = 50000, isOffscreen = 30022;
            Check((int)button.GetCurrentPropertyValue(controlType) == buttonType &&
                !(bool)button.GetCurrentPropertyValue(isOffscreen), "Fixture button offscreen or invalid");
            return true;
        }

        // The probe is in the source's empty lower margin, below the previews.
        // Require an owned, unobstructed hit both before and after the single
        // desktop pixel read. The only allowed overlay is our source itself.
        void Guard(IntPtr source, Point pt, IntPtr target)
        {
            int visited = 0;
            for (IntPtr h = GetTopWindow(IntPtr.Zero); h != target; h = GetWindow(h, 2)) {
                Check(h != IntPtr.Zero && ++visited < 4096 && IsWindow(h), "Uncertain Z order");
                if (h != source && IsWindowVisible(h))
                    Check(!Area(h).Contains(pt), "Source probe obstructed");
            }
            Check(Owns(self, source) && Owns(self, Handle) && IsWindowVisible(source) &&
                IsWindowVisible(Handle) && Area(Handle).Contains(pt) && Area(source).Contains(pt) &&
                WindowFromPoint(pt) == target, "Unexpected source hit");
        }

        public sealed class Sample
        {
            public int Style, ExStyle, Alpha = -1;
            public bool Button, Foreground, Visible;
            public string Hit;
        }

        public Sample Inspect(InputSource source)
        {
            var h = source.Handle;
            var p = source.PointToScreen(new Point(320,336));
            var result = new Sample {
                Style = GetWindowLongW(h, -16), ExStyle = GetWindowLongW(h,-20),
                Button = Button(), Foreground = GetForegroundWindow() == h, Visible = IsWindowVisible(h)
            };
            byte alpha;
            uint key, flags;
            if ((result.ExStyle & 0x80000) != 0 && GetLayeredWindowAttributes(h, out key, out alpha, out flags)
                && (flags & 2) != 0) result.Alpha = alpha;
            var hit = WindowFromPoint(p);
            result.Hit = hit == h ? "source" : hit == Handle ? "backing" : "other";
            return result;
        }

        public void VerifyDesktop(InputSource source, bool parked)
        {
            var h = source.Handle;
            var pt = source.PointToScreen(new Point(320,336));
            var target = parked ? Handle : h;
            var expected = parked ? BackColor : source.BackColor;
            Guard(h, pt, target);
            var dc = GetDC(IntPtr.Zero);
            Check(dc != IntPtr.Zero, "GetDC");
            uint pixel;
            try { pixel = GetPixel(dc, pt.X, pt.Y); }
            finally { ReleaseDC(IntPtr.Zero, dc); }
            Guard(h, pt, target);
            Check(pixel != uint.MaxValue && Near(Color.FromArgb((byte)pixel,
                (byte)(pixel >> 8), (byte)(pixel >> 16)), expected), "Source visibility mismatch");
        }
    }
}
