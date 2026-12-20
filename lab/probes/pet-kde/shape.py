# The X input shape of each window id given: the rectangles that take clicks,
# in the window's pixels. `python3 shape.py $(xdotool search --name "Cube Pet")`
import ctypes, sys

x11, xext = ctypes.CDLL("libX11.so.6"), ctypes.CDLL("libXext.so.6")


class Rect(ctypes.Structure):
    _fields_ = [("x", ctypes.c_short), ("y", ctypes.c_short), ("w", ctypes.c_ushort), ("h", ctypes.c_ushort)]


SHAPE_INPUT = 2
x11.XOpenDisplay.restype = ctypes.c_void_p
xext.XShapeGetRectangles.restype = ctypes.POINTER(Rect)
xext.XShapeGetRectangles.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_int)]
display = x11.XOpenDisplay(None)
for wid in sys.argv[1:]:
    n, order = ctypes.c_int(), ctypes.c_int()
    r = xext.XShapeGetRectangles(display, int(wid, 0), SHAPE_INPUT, ctypes.byref(n), ctypes.byref(order))
    print(wid, [(r[i].x, r[i].y, r[i].w, r[i].h) for i in range(n.value)])
