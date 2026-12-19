"""Which way of making a window leaves focus where it was? One case per process:
plain, style, style+show, late or shownoactivate."""
import ctypes, sys, time
from ctypes import wintypes
u = ctypes.WinDLL("user32", use_last_error=True)
u.GetForegroundWindow.restype = wintypes.HWND
u.CreateWindowExW.restype = wintypes.HWND
u.CreateWindowExW.argtypes = [wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD] + [ctypes.c_int] * 4 + [wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, wintypes.LPVOID]
u.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
u.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND] + [ctypes.c_int] * 4 + [wintypes.UINT]
u.SetWindowLongPtrW.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_ssize_t]; u.SetWindowLongPtrW.restype = ctypes.c_ssize_t
TOP, TOOL, NOACT, POPUP = 0x8, 0x80, 0x08000000, 0x80000000
case = sys.argv[1]
def pump(s):
    m, end = wintypes.MSG(), time.time() + s
    while time.time() < end:
        while u.PeekMessageW(ctypes.byref(m), None, 0, 0, 1): u.DispatchMessageW(ctypes.byref(m))
        time.sleep(0.01)
before = u.GetForegroundWindow()
ex = TOP | TOOL | (NOACT if case in ("style", "style+show") else 0)
h = u.CreateWindowExW(ex, "Static", "probe", POPUP, 40, 40, 160, 160, None, None, None, None)
made = u.GetForegroundWindow()
if case == "late": u.SetWindowLongPtrW(h, -20, TOP | TOOL | NOACT)
u.ShowWindow(h, 5 if case in ("plain", "style+show", "late") else 4)  # SW_SHOW / SW_SHOWNOACTIVATE
pump(0.4); shown = u.GetForegroundWindow()
for i in range(10):  # animate: move and re-raise
    u.SetWindowPos(h, -1, 40 + i, 40, 160, 160, 0x10 if case != "plain" else 0); pump(0.02)
print(f"{case:11} created: {'kept' if made == before else 'MOVED'} | shown: {'kept' if shown == before else 'MOVED'} | animated: {'kept' if u.GetForegroundWindow() == before else 'MOVED'}")
