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


def operations(node):
    action = node.get_action_iface()
    return [] if action is None else [
        action.get_action_name(i) for i in range(min(action.get_n_actions(), 8))
    ]


def perform(request):
    pid, expected, action = request["pid"], request["identity"], request["action"]
    if expected[2] != os.getuid() or identity(pid) != expected:
        raise ValueError("The permitted application changed or exited.")
    if action not in ("tree", "invoke"):
        raise ValueError("Only accessibility tree and named actions are available.")
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    if desktop is None or desktop.get_child_count() > 512:
        raise ValueError("The accessibility bus is unavailable or has too many applications.")
    roots = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    roots = [node for node in roots if node is not None and node.get_process_id() == pid]
    if len(roots) != 1:
        raise ValueError("The permitted process must expose exactly one AT-SPI application.")
    root = roots[0]
    if action == "tree":
        controls = []
        for node in walk(root):
            name, role, actions = node.get_name() or "", node.get_role_name() or "", operations(node)
            if name or actions:
                controls.append({"name": name[:160], "role": role[:80], "operations": [a[:80] for a in actions]})
        if identity(pid) != expected:
            raise ValueError("The permitted application changed or exited.")
        return {"text": json.dumps(controls[:80], ensure_ascii=False)}
    matches = [node for node in walk(root) if node.get_name() == request["name"] and node.get_role_name() == request["role"]]
    if len(matches) != 1 or matches[0].get_process_id() != pid or identity(pid) != expected:
        raise ValueError("Expected exactly one matching control in the permitted process.")
    node = matches[0]
    indices = [i for i, name in enumerate(operations(node)) if name == request["operation"]]
    if len(indices) != 1 or not node.get_action_iface().do_action(indices[0]):
        raise ValueError("The permitted application did not accept that action.")
    return {"text": "Application accepted the action. Inspect its tree to verify the result."}


try:
    print(json.dumps(perform(json.loads(sys.stdin.readline()))))
except Exception as error:
    print(json.dumps({"error": str(error)[:512]}))
