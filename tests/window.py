"""The hands for tests/window.mjs: types, points and copies in an X window system, as told line by line."""
import ctypes, json, select, sys

x, t, s = ctypes.CDLL("libX11.so.6"), ctypes.CDLL("libXtst.so.6"), ctypes.CDLL("libSDL3.so.0")
x.XOpenDisplay.restype = ctypes.c_void_p
s.SDL_GetClipboardText.restype = ctypes.c_char_p
d = ctypes.c_void_p(x.XOpenDisplay(None))
assert d.value, "no display"
assert s.SDL_Init(0x20), "no SDL"
# Windows can vanish while they are looked at, which would end this program.
quiet = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)(lambda *_: 0)
x.XSetErrorHandler(quiet)


def focus():
    """There is no window manager to give the window the keyboard."""
    root, parent, kids, n = ctypes.c_ulong(), ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint()
    x.XQueryTree(d, ctypes.c_ulong(x.XDefaultRootWindow(d)), ctypes.byref(root), ctypes.byref(parent), ctypes.byref(kids), ctypes.byref(n))
    for k in kids[: n.value]:
        r, a, b, w, h, bw, depth = ctypes.c_ulong(), *(ctypes.c_int() for _ in range(2)), *(ctypes.c_uint() for _ in range(4))
        x.XGetGeometry(d, ctypes.c_ulong(k), *map(ctypes.byref, (r, a, b, w, h, bw, depth)))
        if w.value >= 640:
            x.XMoveWindow(d, ctypes.c_ulong(k), 0, 0)
            x.XSetInputFocus(d, ctypes.c_ulong(k), 1, 0)
            return f"{w.value}x{h.value}"
    return ""


print("ready", flush=True)
while True:
    s.SDL_PumpEvents()
    # Others may be waiting for what was copied here.
    if not select.select([sys.stdin], [], [], 0.01)[0]:
        continue
    line = sys.stdin.readline()
    if not line:
        break
    what, _, rest = line.strip().partition(" ")
    n, said = [int(i) for i in rest.split()] if what != "copy" else [], "done"
    if what == "key": t.XTestFakeKeyEvent(d, n[0] + 8, n[1], 0)
    elif what == "move": t.XTestFakeMotionEvent(d, -1, n[0], n[1], 0)
    elif what == "by": t.XTestFakeRelativeMotionEvent(d, n[0], n[1], 0)
    elif what == "button": t.XTestFakeButtonEvent(d, n[0], n[1], 0)
    elif what == "focus": said = focus()
    elif what == "copy": s.SDL_SetClipboardText(json.loads(rest).encode())
    elif what == "paste": said = json.dumps((s.SDL_GetClipboardText() or b"").decode())
    x.XSync(d, 0)
    print(said, flush=True)
