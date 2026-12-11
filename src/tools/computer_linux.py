import base64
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
from gi.repository import Atspi, Gdk

Atspi.init()
apps = {}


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


def batch(process, steps):
    for index, step in enumerate(steps):
        try:
            invoke(application_root(process), step)
            expected = step["expect"]
            until = time.monotonic() + 1.0
            while (next(matching(application_root(process), expected), None) is not None) != expected["present"]:
                if time.monotonic() >= until:
                    raise ValueError("Action ran, but the expected accessibility state was not observed")
                time.sleep(0.05)
        except (ValueError, RuntimeError, OSError, gi.repository.GLib.Error) as error:
            raise ValueError(f"Step {index + 1} ({index} verified): {error}. Later steps were not run.") from error
    return {"text": f"Verified all {len(steps)} steps against the accessibility tree."}


def perform(request):
    action = request["action"]
    if action == "screenshot":
        root = Gdk.get_default_root_window()
        image = Gdk.pixbuf_get_from_window(root, 0, 0, root.get_width(), root.get_height())
        _, png = image.save_to_bufferv("png", [], [])
        return {"text": "Isolated desktop screenshot (1280×800).", "png": base64.b64encode(png).decode()}
    alias = request["app"]
    process = apps.get(alias)
    if action == "open":
        if process is not None and process.poll() is None:
            return {"text": "Application is already running."}
        apps[alias] = subprocess.Popen(
            [request["executable"]], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        return {"text": "Application started. Use tree to inspect its accessibility controls."}
    if action == "batch":
        return batch(process, request["steps"])
    root = application_root(process)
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


for line in sys.stdin:
    try:
        response = perform(json.loads(line))
    except (ValueError, RuntimeError, OSError, gi.repository.GLib.Error) as error:
        response = {"error": str(error)[:512]}
    print("EVIQ " + json.dumps(response), file=protocol, flush=True)
