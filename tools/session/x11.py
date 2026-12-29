"""Mouse and window control for tools/test-session.sh: click X Y, move X Y, close."""
import ctypes as C
import sys
import time

x = C.CDLL("libX11.so.6")
x.XOpenDisplay.restype = C.c_void_p
x.XInternAtom.restype = x.XDefaultRootWindow.restype = C.c_ulong
d = C.c_void_p(x.XOpenDisplay(None))


class Message(C.Structure):
    _fields_ = [("type", C.c_int), ("serial", C.c_ulong), ("send_event", C.c_int), ("display", C.c_void_p),
                ("window", C.c_ulong), ("message_type", C.c_ulong), ("format", C.c_int), ("data", C.c_long * 5)]


class Event(C.Union):
    _fields_ = [("message", Message), ("pad", C.c_long * 24)]


def mouse(px, py, press):
    t = C.CDLL("libXtst.so.6")
    t.XTestFakeMotionEvent(d, -1, px, py, 0)
    x.XFlush(d)
    time.sleep(.25)
    if press:
        for down in 1, 0:
            t.XTestFakeButtonEvent(d, 1, down, 0)
            x.XFlush(d)
            time.sleep(.1)


def close():
    """Asks the Resguard window to close, like the button of a title bar."""
    root, parent, children, n = C.c_ulong(), C.c_ulong(), C.POINTER(C.c_ulong)(), C.c_uint()
    x.XQueryTree(d, C.c_ulong(x.XDefaultRootWindow(d)), C.byref(root), C.byref(parent), C.byref(children), C.byref(n))
    for i in range(n.value):
        name = C.c_char_p()
        x.XFetchName(d, C.c_ulong(children[i]), C.byref(name))
        if name.value == b"Resguard":
            e = Event()
            m = e.message
            m.type, m.window, m.format = 33, children[i], 32
            m.message_type, m.data[0] = x.XInternAtom(d, b"WM_PROTOCOLS", 0), x.XInternAtom(d, b"WM_DELETE_WINDOW", 0)
            x.XSendEvent(d, C.c_ulong(children[i]), 0, 0, C.byref(e))
    x.XSync(d, 0)


if sys.argv[1] == "close":
    close()
else:
    mouse(int(sys.argv[2]), int(sys.argv[3]), sys.argv[1] == "click")
