#!/usr/bin/env python3
"""Plan step O0 (plans/20261029.OnlineLibraries.md, 7.3): can a GTK3 GtkPlug
holding a WebKit view take the keyboard when its parent is a plain X11
window, as Slimphonic's plugin companion window is (not a GtkSocket)?

    python3 -I xembed_spike.py            # plain parent, no XEMBED replies
    python3 -I xembed_spike.py --xembed   # parent answers XEMBED_REQUEST_FOCUS

The parent is a bare Xlib window made through ctypes (no GTK), like the
companion. It starts this script again as the plug child. In each mode:
click into the "type here" field and into Splice's search box and type.
The child prints every key it receives; the parent prints the XEMBED
traffic.
"""

import ctypes
import ctypes.util
import os
import subprocess
import sys

XEMBED_EMBEDDED_NOTIFY = 0
XEMBED_WINDOW_ACTIVATE = 1
XEMBED_REQUEST_FOCUS = 3
XEMBED_FOCUS_IN = 4
XEMBED_NAMES = {0: "EMBEDDED_NOTIFY", 1: "WINDOW_ACTIVATE", 2: "WINDOW_DEACTIVATE",
                3: "REQUEST_FOCUS", 4: "FOCUS_IN", 5: "FOCUS_OUT", 6: "FOCUS_NEXT",
                7: "FOCUS_PREV", 10: "MODALITY_ON", 11: "MODALITY_OFF"}

# Xlib event types and masks
KeyPress, ButtonPress, FocusIn, FocusOut = 2, 4, 9, 10
CreateNotify, ConfigureNotify, ReparentNotify, ClientMessage = 16, 22, 21, 33
StructureNotifyMask = 1 << 17
SubstructureNotifyMask = 1 << 19
FocusChangeMask = 1 << 21
ButtonPressMask = 1 << 2
KeyPressMask = 1 << 0


class XEvent(ctypes.Union):
    _fields_ = [("type", ctypes.c_int), ("pad", ctypes.c_long * 24)]


def ulong_at(event, offset):
    return ctypes.c_ulong.from_buffer(event, offset).value


def int_at(event, offset):
    return ctypes.c_int.from_buffer(event, offset).value


def run_parent(xembed):
    x = ctypes.CDLL(ctypes.util.find_library("X11"))
    x.XOpenDisplay.restype = ctypes.c_void_p
    x.XOpenDisplay.argtypes = [ctypes.c_char_p]
    d = ctypes.c_void_p(x.XOpenDisplay(None))
    for name, res, args in [
        ("XDefaultRootWindow", ctypes.c_ulong, [ctypes.c_void_p]),
        ("XCreateSimpleWindow", ctypes.c_ulong, [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_int] * 2
         + [ctypes.c_uint] * 3 + [ctypes.c_ulong] * 2),
        ("XInternAtom", ctypes.c_ulong, [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]),
        ("XSelectInput", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]),
        ("XMapWindow", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong]),
        ("XStoreName", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]),
        ("XNextEvent", ctypes.c_int, [ctypes.c_void_p, ctypes.POINTER(XEvent)]),
        ("XSendEvent", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long,
                                      ctypes.POINTER(XEvent)]),
        ("XSetInputFocus", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]),
        ("XResizeWindow", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]),
        ("XFlush", ctypes.c_int, [ctypes.c_void_p]),
    ]:
        getattr(x, name).restype = res
        getattr(x, name).argtypes = args

    root = x.XDefaultRootWindow(d)
    win = x.XCreateSimpleWindow(d, root, 0, 0, 1400, 900, 0, 0, 0x202020)
    x.XStoreName(d, win, b"O0 spike parent (" + (b"xembed" if xembed else b"plain") + b")")
    x.XSelectInput(d, win, StructureNotifyMask | SubstructureNotifyMask | FocusChangeMask)
    x.XMapWindow(d, win)
    x.XFlush(d)
    xembed_atom = x.XInternAtom(d, b"_XEMBED", 0)
    child = subprocess.Popen([sys.executable, "-I", os.path.abspath(__file__), "--plug", str(win)],
                             env={**os.environ, "GDK_BACKEND": "x11"})
    plug = 0
    size = (1400, 900)

    def send_xembed(message, detail=0, data1=0):
        ev = XEvent()
        buf = (ctypes.c_char * ctypes.sizeof(ev)).from_buffer(ev)
        ctypes.memset(buf, 0, ctypes.sizeof(ev))
        ctypes.c_int.from_buffer(ev, 0).value = ClientMessage
        ctypes.c_ulong.from_buffer(ev, 32).value = plug
        ctypes.c_ulong.from_buffer(ev, 40).value = xembed_atom
        ctypes.c_int.from_buffer(ev, 48).value = 32
        for i, v in enumerate([0, message, detail, data1, 0]):
            ctypes.c_long.from_buffer(ev, 56 + 8 * i).value = v
        x.XSendEvent(d, plug, 0, 0, ctypes.byref(ev))
        x.XFlush(d)
        print(f"[parent] sent {XEMBED_NAMES.get(message, message)}", flush=True)

    ev = XEvent()
    while child.poll() is None:
        x.XNextEvent(d, ctypes.byref(ev))
        t = ev.type
        # A plug's window is created in the parent or reparented into it.
        created = t == CreateNotify and ulong_at(ev, 32) == win
        reparented = t == ReparentNotify and ulong_at(ev, 48) == win
        if (created or reparented) and not plug:
            plug = ulong_at(ev, 40)
            print(f"[parent] plug window {plug:#x} docked", flush=True)
            x.XResizeWindow(d, plug, *size)
            if xembed:
                send_xembed(XEMBED_EMBEDDED_NOTIFY, data1=win)
                send_xembed(XEMBED_WINDOW_ACTIVATE)
        elif t == ConfigureNotify and ulong_at(ev, 40) == win:
            size = (int_at(ev, 56), int_at(ev, 60))
            if plug:
                x.XResizeWindow(d, plug, *size)
        elif t == ClientMessage and ulong_at(ev, 40) == xembed_atom:
            message = ctypes.c_long.from_buffer(ev, 64).value
            print(f"[parent] got {XEMBED_NAMES.get(message, message)}", flush=True)
            if xembed and message == XEMBED_REQUEST_FOCUS and plug:
                x.XSetInputFocus(d, plug, 2, 0)  # RevertToParent, CurrentTime
                send_xembed(XEMBED_WINDOW_ACTIVATE)
                send_xembed(XEMBED_FOCUS_IN)
        elif t in (FocusIn, FocusOut):
            print(f"[parent] {'FocusIn' if t == FocusIn else 'FocusOut'}", flush=True)
            if xembed and t == FocusIn and plug:
                send_xembed(XEMBED_WINDOW_ACTIVATE)


def run_plug(parent_xid):
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("WebKit2", "4.1")
    from gi.repository import Gtk, WebKit2

    plug = Gtk.Plug.new(parent_xid)
    plug.connect("destroy", Gtk.main_quit)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    entry = Gtk.Entry(placeholder_text="type here (a GTK field)")
    entry.connect("key-press-event", lambda _w, e: print(f"[plug] entry key {e.keyval}", flush=True))
    view = WebKit2.WebView()
    view.connect("key-press-event", lambda _w, e: print(f"[plug] web key {e.keyval}", flush=True))
    view.load_uri("https://splice.com/sounds/search/samples")
    box.pack_start(entry, False, False, 0)
    box.pack_start(view, True, True, 0)
    plug.add(box)
    plug.connect("embedded", lambda *_: print(f"[plug] embedded={plug.get_embedded()}", flush=True))
    plug.show_all()
    # A plug waits for its embedder to map it (XEmbed); a plain X11 parent never does, so
    # the plug maps its own window, as the web child does.
    plug.get_window().show()
    plug.get_window().move_resize(0, 0, 1400, 900)
    print(f"[plug] window {plug.get_window().get_xid():#x} shown", flush=True)
    Gtk.main()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--plug":
        run_plug(int(sys.argv[2]))
    else:
        run_parent("--xembed" in sys.argv)
