"""Read the sandbox window's native accessibility tree, including child WebViews."""

import json
import os
import sys
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402


def belongs(node):
    try:
        return ("HOME=" + sys.argv[1] + "\0").encode() in Path(
            f"/proc/{node.get_process_id()}/environ"
        ).read_bytes()
    except (OSError, GLib.Error):
        return False


def read(node, depth=0):
    if depth > 30:
        raise RuntimeError("accessibility tree is deeper than expected")
    states = node.get_state_set()
    result = {
        "role": node.get_role_name(),
        "name": node.get_name(),
        "attributes": node.get_attributes(),
        "showing": states.contains(Atspi.StateType.SHOWING),
    }
    try:
        component = node.get_component_iface()
        if component:
            rect = component.get_extents(Atspi.CoordType.SCREEN)
            result["rect"] = dict(x=rect.x, y=rect.y, width=rect.width, height=rect.height)
        text = node.get_text_iface()
        if text:
            result["text"] = Atspi.Text.get_text(text, 0, -1)
    except GLib.Error:
        pass
    result["children"] = [read(node.get_child_at_index(i), depth + 1)
                          for i in range(node.get_child_count())]
    return result


if os.environ.get("GSETTINGS_BACKEND") != "memory":
    raise RuntimeError("run this scenario with GSETTINGS_BACKEND=memory dbus-run-session")
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
for setting in ("IsEnabled", "ScreenReaderEnabled"):
    bus.call_sync("org.a11y.Bus", "/org/a11y/bus",
                  "org.freedesktop.DBus.Properties", "Set",
                  GLib.Variant("(ssv)", ("org.a11y.Status", setting, GLib.Variant("b", True))),
                  None, Gio.DBusCallFlags.NONE, 4000, None)
Atspi.set_timeout(2000, 4000)
desktop = Atspi.get_desktop(0)
print(json.dumps([read(app) for i in range(desktop.get_child_count())
                  if (app := desktop.get_child_at_index(i)) and belongs(app)]))
