#!/usr/bin/python3
"""Test backend for xdg-desktop-portal: grants everything, shares the given PipeWire nodes, joined by a comma,, and
writes each input call to a log. Only for tests/portal/run.sh."""
import os, signal, sys, dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

NODES, LOG = [int(n) for n in sys.argv[1].split(",")], open(sys.argv[2], "w", buffering=1)
SIZES, PLACES = [(1280, 720), (1024, 768)], [(0, 0), (1280, 0)]
CAST, REMOTE = "org.freedesktop.impl.portal.ScreenCast", "org.freedesktop.impl.portal.RemoteDesktop"
DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
name = dbus.service.BusName("org.freedesktop.impl.portal.desktop.mock", bus)

def log(*a): print(*a, file=LOG)

class Session(dbus.service.Object):
    @dbus.service.method("org.freedesktop.impl.portal.Session")
    def Close(self): log("closed")
    @dbus.service.signal("org.freedesktop.impl.portal.Session")
    def Closed(self): log("stopped by user")

class Backend(dbus.service.Object):
    options = {}
    def _create(self, session):
        self.session = Session(bus, session)
        return dbus.UInt32(0), {"session_id": "test"}
    def _streams(self, extra):
        log("start", sorted((k, int(v) if isinstance(v, int) else str(v)) for k, v in self.options.items()))
        def stream(node, size, at):
            props = dbus.Dictionary({"size": dbus.Struct(size, signature="ii"), "position": dbus.Struct(at, signature="ii"), "source_type": dbus.UInt32(1)}, signature="sv")
            return dbus.Struct((dbus.UInt32(node), props), signature="ua{sv}")
        screens = [stream(*s) for s in zip(NODES, SIZES, PLACES)][:None if self.options.get("multiple") else 1]
        r = {"streams": dbus.Array(screens, signature="(ua{sv})"),
             "persist_mode": dbus.UInt32(2), "restore_data": dbus.Struct(("mock", dbus.UInt32(1), dbus.String("x", variant_level=1)), signature="suv")}
        r.update(extra)
        return dbus.UInt32(0), dbus.Dictionary(r, signature="sv")
    @dbus.service.method(CAST, in_signature="oosa{sv}", out_signature="ua{sv}")
    def CreateSession(self, h, s, app, o): return self._create(s)
    @dbus.service.method(CAST, in_signature="oosa{sv}", out_signature="ua{sv}")
    def SelectSources(self, h, s, app, o): self.options.update(o); return dbus.UInt32(0), dbus.Dictionary({}, signature="sv")
    @dbus.service.method(CAST, in_signature="oossa{sv}", out_signature="ua{sv}")
    def Start(self, h, s, app, parent, o): return self._streams({})
    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, i, p): return self.GetAll(i)[p]
    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, i):
        if i == CAST: return {"AvailableSourceTypes": dbus.UInt32(3), "AvailableCursorModes": dbus.UInt32(7), "version": dbus.UInt32(5)}
        if i == REMOTE: return {"AvailableDeviceTypes": dbus.UInt32(7), "version": dbus.UInt32(2)}
        return {}

class Remote(Backend):
    """RemoteDesktop has methods of the same names, so it needs its own class and is exported in a second process."""
    @dbus.service.method(REMOTE, in_signature="oosa{sv}", out_signature="ua{sv}")
    def CreateSession(self, h, s, app, o): return self._create(s)
    @dbus.service.method(REMOTE, in_signature="oosa{sv}", out_signature="ua{sv}")
    def SelectDevices(self, h, s, app, o): self.options.update(o); return dbus.UInt32(0), dbus.Dictionary({}, signature="sv")
    @dbus.service.method(REMOTE, in_signature="oossa{sv}", out_signature="ua{sv}", async_callbacks=("ok", "err"))
    def Start(self, h, s, app, parent, o, ok, err):
        # With this file, somebody thinks for a while and then says no.
        if os.path.exists(sys.argv[2] + ".no"): GLib.timeout_add(6000, lambda: ok(dbus.UInt32(1), dbus.Dictionary({}, signature="sv")))
        else: ok(*self._streams({"devices": dbus.UInt32(3)}))
    @dbus.service.method(REMOTE, in_signature="oa{sv}udd")
    def NotifyPointerMotionAbsolute(self, s, o, stream, x, y): log("abs", f"{x:.1f} {y:.1f}", "ok" if stream == NODES[0] else "second" if stream == NODES[1] else f"WRONG STREAM {stream}")
    @dbus.service.method(REMOTE, in_signature="oa{sv}dd")
    def NotifyPointerMotion(self, s, o, dx, dy): log("rel", f"{dx:.0f} {dy:.0f}")
    @dbus.service.method(REMOTE, in_signature="oa{sv}iu")
    def NotifyPointerButton(self, s, o, b, st): log("button", hex(b), int(st))
    @dbus.service.method(REMOTE, in_signature="oa{sv}ui")
    def NotifyPointerAxisDiscrete(self, s, o, axis, n): log("wheel", int(axis), int(n))
    @dbus.service.method(REMOTE, in_signature="oa{sv}dd")
    def NotifyPointerAxis(self, s, o, dx, dy): log("scroll", f"{dx:.1f} {dy:.1f}")
    @dbus.service.method(REMOTE, in_signature="oa{sv}iu")
    def NotifyKeyboardKeycode(self, s, o, k, st): log("key", int(k), int(st))

kind = Remote if sys.argv[3:] == ["control"] else Backend
backend = kind(name, "/org/freedesktop/portal/desktop")
# SIGUSR1 plays the part of "Stop sharing" in the system tray.
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, lambda: backend.session.Closed() or True)
log("ready", NODES)
GLib.MainLoop().run()
