import base64
import ctypes
import json
import os
import subprocess
import sys
import time

protocol = os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8")
os.dup2(sys.stderr.fileno(), sys.stdout.fileno())

import gi

gi.require_version("Atspi", "2.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Atspi, Gdk, GdkPixbuf, GLib

Atspi.init()
apps = {}
previous_frames = {}
DIGITS = ("75557", "26227", "71747", "71717", "55711", "74717", "74757", "71111", "75757", "75717")


def descendants(root):
    stack = [root]
    count = 0
    while stack:
        node = stack.pop()
        count += 1
        if count > 512:
            raise ValueError("Accessibility tree exceeds 512 nodes")
        yield node
        children = node.get_child_count()
        if children + len(stack) + count > 512:
            raise ValueError("Accessibility tree exceeds 512 nodes")
        for index in reversed(range(children)):
            child = node.get_child_at_index(index)
            if child is not None:
                stack.append(child)


def application_root(process):
    if process is None or process.poll() is not None:
        raise ValueError("Application is not running; open it first")
    desktop = Atspi.get_desktop(0)
    roots = (desktop.get_child_at_index(i) for i in range(desktop.get_child_count()))
    root = next((node for node in roots if node is not None and node.get_process_id() == process.pid), None)
    if root is None:
        raise ValueError("Application has not exposed an AT-SPI tree under its process ID")
    return root


def matching(root, selector):
    return (node for node in descendants(root)
            if node.get_name() == selector["name"] and node.get_role_name() == selector["role"])


def invoke(root, selector):
    matches = list(matching(root, selector))
    if len(matches) != 1:
        raise ValueError("Expected exactly one element with that name and role")
    interface = matches[0].get_action_iface()
    if interface is None:
        raise ValueError("Element does not expose accessibility actions")
    operations = [i for i in range(min(interface.get_n_actions(), 8)) if interface.get_action_name(i) == selector["operation"]]
    if len(operations) != 1 or not interface.do_action(operations[0]):
        raise ValueError("The application did not accept the accessibility action")


def batch(process, steps, pictures):
    for index, step in enumerate(steps):
        try:
            invoke(application_root(process), step)
            expected = step["expect"]
            until = time.monotonic() + 1.0
            while (next(matching(application_root(process), expected), None) is not None) != expected["present"]:
                if time.monotonic() >= until:
                    raise ValueError("Action ran, but the expected accessibility state was not observed")
                time.sleep(0.05)
            if pictures is not None:
                pictures.append(picture())
        except (ValueError, RuntimeError, OSError, gi.repository.GLib.Error) as error:
            raise ValueError(f"Step {index + 1} ({index} verified): {error}. Later steps were not run.") from error
    return {"text": f"Verified all {len(steps)} steps against the accessibility tree."}


def capture():
    window = Gdk.get_default_root_window()
    return Gdk.pixbuf_get_from_window(window, 0, 0, window.get_width(), window.get_height())


def picture():
    frame = capture().scale_simple(640, 400, GdkPixbuf.InterpType.BILINEAR)
    _, png = frame.save_to_bufferv("png", [], [])
    return base64.b64encode(png).decode()


def marked_frame(alias, root, full):
    pixbuf = capture()
    width, height = pixbuf.get_width(), pixbuf.get_height()
    pixels = pixbuf.get_pixels()
    stride, channels = pixbuf.get_rowstride(), pixbuf.get_n_channels()
    row_bytes = width * 3
    if channels == 3:
        frame = bytearray(b"".join(pixels[i:i + row_bytes] for i in range(0, height * stride, stride)))
    else:
        frame = bytearray(b"".join(pixels[y * stride + x * channels:y * stride + x * channels + 3]
                                   for y in range(height) for x in range(width)))

    def fill(left, top, right, bottom, color):
        left, top, right, bottom = max(0, left), max(0, top), min(width, right), min(height, bottom)
        if right <= left or bottom <= top:
            return
        for y in range(top, bottom):
            start = y * row_bytes
            frame[start + left * 3:start + right * 3] = color * (right - left)

    marks = []
    for node in descendants(root):
        if node.get_action_iface() is None or not node.get_state_set().contains(Atspi.StateType.SHOWING):
            continue
        component = node.get_component_iface()
        if component is None:
            continue
        rect = component.get_extents(Atspi.CoordType.SCREEN)
        bounds = (max(0, rect.x), max(0, rect.y), min(width, rect.x + rect.width), min(height, rect.y + rect.height))
        x, y, right, bottom = bounds
        if x >= right or y >= bottom:
            continue
        label = str(len(marks) + 1)
        orange = b"\xfc\x5a\x19"
        fill(x, y, right, min(y + 2, bottom), orange)
        fill(x, max(bottom - 2, y), right, bottom, orange)
        fill(x, y, min(x + 2, right), bottom, orange)
        fill(max(right - 2, x), y, right, bottom, orange)
        label_x, label_y = min(x, width - 20), min(y, height - 14)
        fill(label_x, label_y, label_x + 20, label_y + 14, b"\x41\x15\x00")
        for digit_index, digit in enumerate(label):
            for dy, row in enumerate(DIGITS[int(digit)]):
                for dx in range(3):
                    if int(row) & (4 >> dx):
                        px, py = label_x + 2 + digit_index * 8 + dx * 2, label_y + 2 + dy * 2
                        fill(px, py, px + 2, py + 2, b"\xff\xff\xff")
        marks.append({"mark": int(label), "name": (node.get_name() or "")[:160], "role": (node.get_role_name() or "")[:80]})
        if len(marks) == 40:
            break
    previous = previous_frames.get(alias)
    # Keep one baseline; changing apps always forces a full frame.
    previous_frames.clear()
    size = (width, height)
    previous_frames[alias] = (size, frame)
    box = (0, 0, width, height) if full or previous is None or previous[0] != size else changed_bounds(previous[1], frame, width, height)
    result = {"text": json.dumps({"changed_region": box, "marks": marks}, ensure_ascii=False)}
    if box is not None:
        x, y, right, bottom = box
        crop = b"".join(frame[row * row_bytes + x * 3:row * row_bytes + right * 3] for row in range(y, bottom))
        image = GdkPixbuf.Pixbuf.new_from_bytes(GLib.Bytes.new(crop), GdkPixbuf.Colorspace.RGB, False, 8,
                                             right - x, bottom - y, (right - x) * 3)
        _, png = image.save_to_bufferv("png", [], [])
        result["png"] = base64.b64encode(png).decode()
    return result


def changed_bounds(previous, frame, width, height):
    left, top, right, bottom = width, height, 0, 0
    row_bytes = width * 3
    for y in range(height):
        offset = y * row_bytes
        before, after = previous[offset:offset + row_bytes], frame[offset:offset + row_bytes]
        if before == after:
            continue
        top, bottom = min(y, top), y + 1
        for x in range(left):
            if before[x * 3:x * 3 + 3] != after[x * 3:x * 3 + 3]:
                left = x
                break
        for x in range(width - 1, right - 1, -1):
            if before[x * 3:x * 3 + 3] != after[x * 3:x * 3 + 3]:
                right = x + 1
                break
    return (left, top, right, bottom) if bottom else None


def perform(request, pictures):
    action = request["action"]
    if action == "live_frame":
        return {"png": picture()}
    if action in ("live_click", "live_key"):
        return manual_input(action, request)
    if action == "screenshot":
        _, png = capture().save_to_bufferv("png", [], [])
        return {"text": "Isolated desktop screenshot (1280×800).", "png": base64.b64encode(png).decode()}
    alias = request["app"]
    process = apps.get(alias)
    if action == "open":
        if process is not None and process.poll() is None:
            return {"text": "Application is already running."}
        previous_frames.pop(alias, None)
        apps[alias] = subprocess.Popen(
            [request["executable"]], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        return {"text": "Application started. Use tree to inspect its accessibility controls."}
    if action == "batch":
        return batch(process, request["steps"], pictures)
    root = application_root(process)
    if action == "marks":
        return marked_frame(alias, root, request.get("full") is True)
    if action == "tree":
        controls = []
        for node in descendants(root):
            interface = node.get_action_iface()
            operations = [] if interface is None else [
                interface.get_action_name(i)[:80] for i in range(min(interface.get_n_actions(), 8))
            ]
            name, role = node.get_name() or "", node.get_role_name() or ""
            if name or operations:
                controls.append({"name": name[:160], "role": role[:80], "operations": operations})
        return {"text": json.dumps(controls[:80], ensure_ascii=False)}
    invoke(root, request)
    return {"text": "Application accepted the accessibility action. Inspect the tree to verify its effect."}


def manual_input(action, request):
    c_int, c_ulong, c_pointer = ctypes.c_int, ctypes.c_ulong, ctypes.c_void_p
    xlib = ctypes.CDLL("libX11.so.6")
    xtst = ctypes.CDLL("libXtst.so.6")
    xlib.XOpenDisplay.argtypes = [ctypes.c_char_p]
    xlib.XOpenDisplay.restype = c_pointer
    xlib.XCloseDisplay.argtypes = [c_pointer]
    xtst.XTestFakeMotionEvent.argtypes = [c_pointer, c_int, c_int, c_int, c_ulong]
    xtst.XTestFakeButtonEvent.argtypes = [c_pointer, ctypes.c_uint, c_int, c_ulong]
    xtst.XTestFakeKeyEvent.argtypes = [c_pointer, ctypes.c_uint, c_int, c_ulong]
    display = xlib.XOpenDisplay(None)
    if not display:
        raise RuntimeError("Cannot open the isolated Xvfb display")
    try:
        if action == "live_click":
            x, y = request.get("x"), request.get("y")
            if type(x) is not int or type(y) is not int or not (0 <= x < 1280 and 0 <= y < 800):
                raise ValueError("Pointer is outside the isolated desktop")
            xtst.XTestFakeMotionEvent(display, 0, x, y, 0)
            xtst.XTestFakeButtonEvent(display, 1, 1, 0)
            xtst.XTestFakeButtonEvent(display, 1, 0, 0)
        else:
            key = request.get("key")
            if not isinstance(key, str):
                raise ValueError("Missing keyboard input")
            named = {
                "Enter": "Return", "Tab": "Tab", "Escape": "Escape", "Backspace": "BackSpace",
                "ArrowLeft": "Left", "ArrowRight": "Right", "ArrowUp": "Up", "ArrowDown": "Down",
                "Home": "Home", "End": "End", "Delete": "Delete", "PageUp": "Page_Up", "PageDown": "Page_Down",
            }
            symbol = Gdk.keyval_from_name(named[key]) if key in named else Gdk.unicode_to_keyval(ord(key)) if len(key) == 1 else 0
            found, keys = Gdk.Keymap.get_for_display(Gdk.Display.get_default()).get_entries_for_keyval(symbol)
            entry = next((item for item in keys or [] if item.group == 0 and item.level in (0, 1)), None) if found else None
            if entry is None:
                raise ValueError("Key is not available in the isolated display layout")
            xlib.XKeysymToKeycode.argtypes = [c_pointer, c_ulong]
            xlib.XKeysymToKeycode.restype = ctypes.c_ubyte
            shift = xlib.XKeysymToKeycode(display, Gdk.keyval_from_name("Shift_L"))
            if entry.level == 1:
                xtst.XTestFakeKeyEvent(display, shift, 1, 0)
            xtst.XTestFakeKeyEvent(display, entry.keycode, 1, 0)
            xtst.XTestFakeKeyEvent(display, entry.keycode, 0, 0)
            if entry.level == 1:
                xtst.XTestFakeKeyEvent(display, shift, 0, 0)
    finally:
        xlib.XCloseDisplay(display)
    return {}


for line in sys.stdin:
    pictures = None
    try:
        request = json.loads(line)
        pictures = [] if request.get("picture") is True else None
        response = perform(request, pictures)
        if pictures is not None and request["action"] != "batch":
            pictures.append(picture())
    except (ValueError, RuntimeError, OSError, gi.repository.GLib.Error) as error:
        response = {"error": str(error)[:512]}
    if pictures:
        response["pictures"] = pictures
    print("EVIQ " + json.dumps(response), file=protocol, flush=True)
