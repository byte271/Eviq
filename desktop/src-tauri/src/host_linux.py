import json
import os
import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi


def identity(pid):
    path = f"/proc/{pid}"
    with open(path + "/stat", encoding="utf-8", errors="replace") as stat:
        start = stat.read().rsplit(")", 1)[1].split()[19]
    return [os.readlink(path + "/exe"), start, os.stat(path).st_uid]


def walk(root):
    nodes = [root]
    index = 0
    while index < len(nodes):
        node = nodes[index]
        index += 1
        if node is None:
            continue
        yield node
        count = node.get_child_count()
        if count + len(nodes) > 512:
            raise ValueError("Accessibility tree exceeds 512 nodes.")
        nodes.extend(node.get_child_at_index(i) for i in range(count))


def running():
    """Applications on the accessibility bus that the user could permit."""
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    found = []
    for index in range(min(desktop.get_child_count() if desktop else 0, 512)):
        node = desktop.get_child_at_index(index)
        try:
            pid = node.get_process_id()
            if pid <= 1 or pid == os.getppid() or os.stat(f"/proc/{pid}").st_uid != os.getuid():
                continue
            windows = [node.get_child_at_index(i) for i in range(min(node.get_child_count(), 16))]
            titles = [w.get_name() for w in windows if w is not None and w.get_name()]
            if not titles:
                continue
            found.append({"pid": pid, "name": (node.get_name() or os.path.basename(os.readlink(f"/proc/{pid}/exe")))[:80],
                          "window": titles[0][:120], "exe": os.readlink(f"/proc/{pid}/exe")})
        except Exception:
            continue
    return {"apps": found[:64]}


def perform(request):
    pid, expected, action = request["pid"], request["identity"], request["action"]
    if expected[2] != os.getuid() or identity(pid) != expected:
        raise ValueError("The permitted application changed or exited.")
    if action not in ("tree", "invoke", "type", "set", "read"):
        raise ValueError("That action is not available in a real application.")
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    if desktop is None or desktop.get_child_count() > 512:
        raise ValueError("The accessibility bus is unavailable or has too many applications.")
    roots = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    roots = [node for node in roots if node is not None and node.get_process_id() == pid]
    if len(roots) != 1:
        raise ValueError("The permitted process must expose exactly one AT-SPI application.")
    root = roots[0]

    def nodes():
        for node in walk(root):
            if node.get_process_id() == pid:
                yield node

    if action == "tree":
        text = at_describe(nodes(), request.get("query"), request.get("offset") or 0)
    else:
        text = at_act(nodes, request)
    if identity(pid) != expected:
        raise ValueError("The permitted application changed or exited.")
    return {"text": text}


try:
    request = json.loads(sys.stdin.readline())
    print(json.dumps(running() if request.get("action") == "apps" else perform(request)))
except Exception as error:
    print(json.dumps({"error": str(error)[:512]}))
