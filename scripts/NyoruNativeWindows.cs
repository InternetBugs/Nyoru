// MainWindowHandle can select an untitled helper window or miss a hidden NSH host.
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class NyoruNativeWindows {
    private delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc cb, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int length);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr wparam, IntPtr lparam);
    public static IntPtr Find(int pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((handle, param) => {
            uint owner;
            GetWindowThreadProcessId(handle, out owner);
            if (owner != pid) return true;
            var title = new StringBuilder(160);
            GetWindowText(handle, title, title.Capacity);
            if (title.ToString() != "Nyoru") return true;
            found = handle;
            return false;
        }, IntPtr.Zero);
        return found;
    }
    public static bool Close(int pid) {
        var handle = Find(pid);
        return handle != IntPtr.Zero && PostMessage(handle, 0x0010, IntPtr.Zero, IntPtr.Zero);
    }
}
