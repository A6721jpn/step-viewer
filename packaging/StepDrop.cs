using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Automation;
using System.Windows.Forms;

public static class StepDrop
{
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr order, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h, uint type);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);

    static IntPtr RootAt(Point point) { return GetAncestor(WindowFromPoint(point), 2); }

    static void Place(IntPtr handle, int x, int width)
    {
        if (!SetWindowPos(handle, new IntPtr(-1), x, 0, width, 600, 0x40))
            throw new Exception("Window placement failed.");
        Thread.Sleep(350);
    }

    public static void Drop(IntPtr viewer, string path)
    {
        if (Environment.GetEnvironmentVariable("RUNNER_ENVIRONMENT") != "github-hosted" ||
            Environment.GetEnvironmentVariable("GITHUB_ACTIONS") != "true" ||
            Path.GetFileName(path) != "pmi-block.step")
            throw new InvalidOperationException("Only run on a disposable Windows runner with the public STEP fixture.");

        Place(viewer, 0, 800);
        if (RootAt(new Point(400, 300)) != viewer || ModelVisible(viewer))
            throw new Exception("Expected an empty viewer in the foreground.");
        Console.WriteLine("Opening the public STEP fixture in Explorer.");
        Process.Start("explorer.exe", "/select,\"" + path + "\"");
        var folder = new PropertyCondition(AutomationElement.ClassNameProperty, "CabinetWClass");
        var file = new AndCondition(
            new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.ListItem),
            new OrCondition(
                new PropertyCondition(AutomationElement.NameProperty, Path.GetFileName(path)),
                new PropertyCondition(AutomationElement.NameProperty, Path.GetFileNameWithoutExtension(path))));
        var wait = Stopwatch.StartNew();
        while (wait.Elapsed.TotalSeconds < 20)
        {
            foreach (AutomationElement window in AutomationElement.RootElement.FindAll(TreeScope.Children, folder))
            {
                var item = window.FindFirst(TreeScope.Descendants, file);
                if (item == null) continue;
                var explorer = new IntPtr(window.Current.NativeWindowHandle);
                Place(explorer, 0, 620);
                var bounds = item.Current.BoundingRectangle;
                var start = new Point((int)bounds.Left + 20, (int)(bounds.Top + bounds.Height / 2));
                var end = new Point(750, 300);
                if (bounds.IsEmpty || RootAt(start) != explorer || RootAt(end) != viewer)
                    throw new Exception("Explorer item or viewer is obscured.");
                Console.WriteLine("Dragging the STEP file from Explorer into the empty viewer.");
                Cursor.Position = start;
                Thread.Sleep(150);
                mouse_event(2, 0, 0, 0, UIntPtr.Zero);
                try
                {
                    for (int i = 1; i <= 20; i++)
                    {
                        Cursor.Position = new Point(start.X + (end.X - start.X) * i / 20,
                                                    start.Y + (end.Y - start.Y) * i / 20);
                        Thread.Sleep(35);
                    }
                    Thread.Sleep(250);
                }
                finally { mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
                Thread.Sleep(400);
                Place(viewer, 0, 800);
                return;
            }
            Thread.Sleep(300);
        }
        throw new Exception("The STEP file did not appear in Windows Explorer.");
    }

    public static bool ModelVisible(IntPtr viewer)
    {
        if (RootAt(new Point(50, 100)) != viewer || RootAt(new Point(749, 549)) != viewer ||
            RootAt(new Point(400, 300)) != viewer) return false;
        using (var image = new Bitmap(700, 450))
        using (var g = Graphics.FromImage(image))
        {
            g.CopyFromScreen(50, 100, 0, 0, image.Size);
            int shaded = 0;
            for (int y = 0; y < image.Height; y += 4)
                for (int x = 0; x < image.Width; x += 4)
                {
                    Color c = image.GetPixel(x, y);
                    if (c.B > 65 && c.B > c.R + 20 && c.G > c.R) ++shaded;
                }
            return shaded > 100;
        }
    }
}
