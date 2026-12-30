"""Mouse and window control for tools/test-session.sh: click X Y, move X Y, wheel X Y STEPS, type TEXT, close."""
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


def windows():
    """The windows of Resguard."""
    root, parent, children, n = C.c_ulong(), C.c_ulong(), C.POINTER(C.c_ulong)(), C.c_uint()
    x.XQueryTree(d, C.c_ulong(x.XDefaultRootWindow(d)), C.byref(root), C.byref(parent), C.byref(children), C.byref(n))
    for i in range(n.value):
        name = C.c_char_p()
        x.XFetchName(d, C.c_ulong(children[i]), C.byref(name))
        if name.value == b"Resguard":
            yield children[i]


def close():
    """Asks the window to close, like the button of a title bar."""
    for w in windows():
        e = Event()
        m = e.message
        m.type, m.window, m.format = 33, w, 32
        m.message_type, m.data[0] = x.XInternAtom(d, b"WM_PROTOCOLS", 0), x.XInternAtom(d, b"WM_DELETE_WINDOW", 0)
        x.XSendEvent(d, C.c_ulong(w), 0, 0, C.byref(e))
    x.XSync(d, 0)


def wheel(px, py, steps):
    """Turns the wheel down, or up for a negative number."""
    t = C.CDLL("libXtst.so.6")
    t.XTestFakeMotionEvent(d, -1, px, py, 0)
    for _ in range(abs(steps)):
        for down in 1, 0:
            t.XTestFakeButtonEvent(d, 5 if steps > 0 else 4, down, 0)
        x.XFlush(d)
        time.sleep(.03)


def write(text):
    """Only letters without shift, digits, points and Tab (written as |)."""
    t = C.CDLL("libXtst.so.6")
    x.XStringToKeysym.restype = C.c_ulong
    # Nobody else gives the keyboard to a window here.
    for w in windows():
        x.XSetInputFocus(d, C.c_ulong(w), 1, C.c_ulong(0))
    x.XSync(d, 0)
    time.sleep(.2)
    for c in text:
        name = {".": b"period", "-": b"minus", "|": b"Tab"}.get(c, c.encode())
        code = x.XKeysymToKeycode(d, C.c_ulong(x.XStringToKeysym(name)))
        for down in 1, 0:
            t.XTestFakeKeyEvent(d, code, down, 0)
            x.XFlush(d)
            time.sleep(.02)


if sys.argv[1] == "close":
    close()
elif sys.argv[1] == "wheel":
    wheel(*map(int, sys.argv[2:5]))
elif sys.argv[1] == "type":
    write(sys.argv[2])
else:
    mouse(int(sys.argv[2]), int(sys.argv[3]), sys.argv[1] == "click")
