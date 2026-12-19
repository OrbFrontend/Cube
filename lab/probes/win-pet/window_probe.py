"""Pet window rules on Windows, on a bare Tk window: focus, clicks, capture.
Prints answers only; no pixels are kept. Run with `plain` or `noactivate`."""
import ctypes, os, subprocess, sys, tkinter as tk
from ctypes import wintypes
u, g = ctypes.WinDLL("user32", use_last_error=True), ctypes.WinDLL("gdi32")
for f, r, a in [(u.GetForegroundWindow, wintypes.HWND, []), (u.GetAncestor, wintypes.HWND, [wintypes.HWND, wintypes.UINT]),
                (u.WindowFromPoint, wintypes.HWND, [wintypes.POINT]), (u.GetDC, wintypes.HDC, [wintypes.HWND]),
                (u.GetWindowLongPtrW, ctypes.c_ssize_t, [wintypes.HWND, ctypes.c_int]),
                (u.SetWindowLongPtrW, ctypes.c_ssize_t, [wintypes.HWND, ctypes.c_int, ctypes.c_ssize_t]),
                (u.SetWindowDisplayAffinity, wintypes.BOOL, [wintypes.HWND, wintypes.DWORD]),
                (g.CreateCompatibleDC, wintypes.HDC, [wintypes.HDC]), (g.CreateCompatibleBitmap, wintypes.HBITMAP, [wintypes.HDC, ctypes.c_int, ctypes.c_int]),
                (g.SelectObject, wintypes.HGDIOBJ, [wintypes.HDC, wintypes.HGDIOBJ]), (g.GetPixel, wintypes.DWORD, [wintypes.HDC, ctypes.c_int, ctypes.c_int]),
                (g.BitBlt, wintypes.BOOL, [wintypes.HDC] + [ctypes.c_int] * 4 + [wintypes.HDC, ctypes.c_int, ctypes.c_int, wintypes.DWORD])]:
    f.restype, f.argtypes = r, a
u.SetProcessDPIAware()
EX, TRANSPARENT, TOOL, LAYERED, NOACT = -20, 0x20, 0x80, 0x80000, 0x08000000

def run(noactivate):
    before = u.GetForegroundWindow()
    root = tk.Tk(); root.withdraw(); root.overrideredirect(True)
    S = 160; x, y = root.winfo_screenwidth() - S - 40, root.winfo_screenheight() - S - 80
    root.geometry(f"{S}x{S}+{x}+{y}"); root.attributes("-topmost", True); root.attributes("-transparentcolor", "#ff00ff")
    c = tk.Canvas(root, width=S, height=S, bg="#ff00ff", highlightthickness=0); c.pack(); c.create_rectangle(40, 40, 120, 120, fill="#12c8fa", width=0)
    root.update_idletasks(); h = u.GetAncestor(root.winfo_id(), 2)
    if noactivate:
        u.SetWindowLongPtrW(h, EX, u.GetWindowLongPtrW(h, EX) | NOACT | TOOL)
    made = u.GetForegroundWindow(); root.deiconify()
    def settle(ms=400):
        v = tk.IntVar(); root.after(ms, lambda: v.set(1)); root.wait_variable(v)
    settle(); h = u.GetAncestor(root.winfo_id(), 2)
    hit = lambda dx, dy: u.GetAncestor(u.WindowFromPoint(wintypes.POINT(x + dx, y + dy)), 2) == h
    def uia(px, py):
        ps = f"Add-Type -A UIAutomationClient,WindowsBase;[Windows.Automation.AutomationElement]::FromPoint((New-Object Windows.Point {px},{py})).Current.ProcessId"
        p = subprocess.Popen(["powershell", "-NoProfile", "-Command", ps], stdout=subprocess.PIPE, text=True, creationflags=0x08000000)
        while p.poll() is None: settle(50)
        out = p.stdout.read().strip(); return int(out) == os.getpid() if out.isdigit() else f"unknown ({out[:60]!r})"
    def seen():
        s = u.GetDC(None); m = g.CreateCompatibleDC(s); b = g.CreateCompatibleBitmap(s, 1, 1); g.SelectObject(m, b)
        g.BitBlt(m, 0, 0, 1, 1, s, x + 80, y + 80, 0x40CC0020); return g.GetPixel(m, 0, 0) == 0xFAC812
    print(f"--- NOACTIVATE|TOOLWINDOW {'set' if noactivate else 'not set'}")
    print("focus moved by creating it:", made != before, "| pet in front after show:", u.GetForegroundWindow() == h, "| focus as before:", u.GetForegroundWindow() == before)
    print("UI Automation says pet:", uia(x + 80, y + 80)); print("click lands on body:", hit(80, 80), "| on transparent corner:", hit(10, 10))
    ex = u.GetWindowLongPtrW(h, EX); u.SetWindowLongPtrW(h, EX, ex | LAYERED | TRANSPARENT); settle(150)
    print("click-through on, lands on body:", hit(80, 80), "| UI Automation says pet:", uia(x + 80, y + 80)); u.SetWindowLongPtrW(h, EX, ex); settle(150)
    print("click-through off again, lands on body:", hit(80, 80))
    print("in BitBlt capture:", seen(), end=" "); ok = u.SetWindowDisplayAffinity(h, 0x11); settle(300)
    print("| after WDA_EXCLUDEFROMCAPTURE (ok=%s):" % bool(ok), seen())
    root.destroy()
run(sys.argv[1] == 'noactivate')
