using System;
using System.Collections.Specialized;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public static class StepDrop
{
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr order, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] static extern IntPtr GetCapture();
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);

    public static void Drop(IntPtr viewer, string path)
    {
        if (Environment.GetEnvironmentVariable("RUNNER_ENVIRONMENT") != "github-hosted")
            throw new InvalidOperationException("Only run on a disposable Windows runner.");
        Application.OleRequired();
        var target = new Point(400, 300);
        if (!SetWindowPos(viewer, new IntPtr(-1), 0, 0, 800, 600, 0x40) || WindowFromPoint(target) != viewer)
            throw new Exception("The viewer is not visible on the CI desktop.");
        var data = new DataObject();
        data.SetFileDropList(new StringCollection { path });
        using (var source = new Control())
        using (var timer = new Timer { Interval = 100 })
        {
            source.CreateControl();
            var elapsed = Stopwatch.StartNew();
            bool release = false;
            source.QueryContinueDrag += (sender, e) => {
                if (e.EscapePressed || elapsed.Elapsed.TotalSeconds > 5)
                    e.Action = DragAction.Cancel;
                else if (release && WindowFromPoint(Cursor.Position) == viewer)
                    e.Action = DragAction.Drop;
                else
                    e.Action = DragAction.Continue;
            };
            timer.Tick += (sender, e) => {
                // Deliver the button release only to this thread's OLE drag loop.
                IntPtr capture = GetCapture();
                if (capture == IntPtr.Zero) return;
                if (!release) {
                    Cursor.Position = target;
                    release = true;
                } else {
                    PostMessage(capture, 0x0202, IntPtr.Zero, IntPtr.Zero);
                }
            };
            Cursor.Position = new Point(395, 300);
            timer.Start();
            Console.WriteLine("Windows file drop: " + source.DoDragDrop(data, DragDropEffects.Copy));
        }
    }

    public static bool ModelVisible()
    {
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
