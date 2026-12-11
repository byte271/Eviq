# Shared by the isolated-desktop helper and the real-application helper.
# Everything here reads or changes one application through AT-SPI only:
# no pointer, no keyboard events, no screenshots.

STATES = ("checked", "selected", "focused", "expanded", "editable", "pressed")
LISTED = 80


def at_states(node):
    from gi.repository import Atspi
    held = node.get_state_set()
    found = [name for name in STATES if held.contains(getattr(Atspi.StateType, name.upper()))]
    if not held.contains(Atspi.StateType.ENABLED) or not held.contains(Atspi.StateType.SENSITIVE):
        found.append("disabled")
    return found


def at_text(node, limit):
    try:
        iface = node.get_text_iface()
        if iface is None:
            return None
        count = iface.get_character_count()
        if "password" in (node.get_role_name() or ""):
            return "•" * min(count, 8)
        return iface.get_text(0, min(count, limit)) + ("…" if count > limit else "")
    except Exception:
        return None


def at_value(node):
    try:
        iface = node.get_value_iface()
        if iface is None:
            return None
        return {"now": iface.get_current_value(), "min": iface.get_minimum_value(), "max": iface.get_maximum_value()}
    except Exception:
        return None


def at_operations(node):
    iface = node.get_action_iface()
    return [] if iface is None else [iface.get_action_name(i)[:80] for i in range(min(iface.get_n_actions(), 8))]


def at_describe(nodes, query, offset):
    """List controls worth acting on. `query` filters by name, role or text."""
    needle = (query or "").casefold()
    seen, listed, total = {}, [], 0
    for node in nodes:
        name, role = node.get_name() or "", node.get_role_name() or ""
        key = (name, role)
        nth = seen.get(key, 0)
        seen[key] = nth + 1
        operations, states = at_operations(node), at_states(node)
        text, value = at_text(node, 120), at_value(node)
        if not (name or operations or value is not None or "editable" in states):
            continue
        if not (operations or value is not None or "editable" in states) and "disabled" in states:
            states.remove("disabled")
        if needle and needle not in name.casefold() and needle not in role.casefold() and needle not in (text or "").casefold():
            continue
        total += 1
        if total <= offset or len(listed) >= LISTED:
            continue
        entry = {"name": name[:160], "role": role[:80]}
        if nth:
            entry["nth"] = nth
        if operations:
            entry["operations"] = operations
        if states:
            entry["states"] = states
        if text and text != name:
            entry["text"] = text
        if value is not None:
            entry["value"] = value
        listed.append(entry)
    import json
    out = json.dumps(listed, ensure_ascii=False)
    shown = offset + len(listed)
    if total > shown:
        out += f"\n[{shown} of {total} controls shown. Narrow with query, or pass offset={shown}.]"
    elif not listed:
        out += "\n[No control matches." + (" Try a shorter query.]" if needle else "]")
    return out


def at_one(nodes, selector):
    """The single element a selector names: exact name and role, plus `nth` among equals."""
    matches = [node for node in nodes
               if (node.get_name() or "") == selector["name"] and node.get_role_name() == selector["role"]]
    nth = selector.get("nth")
    if nth is None:
        if len(matches) != 1:
            raise ValueError(f"Expected exactly one {selector['role']} named {selector['name']!r}, found {len(matches)}."
                             + (" Pass nth from the tree." if matches else " Read the tree again."))
        return matches[0]
    if type(nth) is not int or not 0 <= nth < len(matches):
        raise ValueError("No such element; read the tree again.")
    return matches[nth]


def at_invoke(node, operation):
    iface = node.get_action_iface()
    if iface is None:
        raise ValueError("Element does not expose accessibility actions.")
    found = [i for i in range(min(iface.get_n_actions(), 8)) if iface.get_action_name(i) == operation]
    if len(found) != 1 or not iface.do_action(found[0]):
        raise ValueError("The application did not accept that action.")


def at_type(node, text, append):
    iface = node.get_editable_text_iface()
    if iface is None or "editable" not in at_states(node) or "disabled" in at_states(node):
        raise ValueError("Element is not an editable text field.")
    if append:
        reader = node.get_text_iface()
        done = iface.insert_text(reader.get_character_count() if reader else 0, text, len(text.encode()))
    else:
        done = iface.set_text_contents(text)
    if not done:
        raise ValueError("The application did not accept the text.")
    held = at_text(node, 4000)
    if held is not None and "password" not in (node.get_role_name() or "") and text not in held:
        raise ValueError("The application reported success but the field does not hold the text.")


def at_set(node, value):
    iface = node.get_value_iface()
    if iface is None or "disabled" in at_states(node):
        raise ValueError("Element has no adjustable value.")
    low, high = iface.get_minimum_value(), iface.get_maximum_value()
    if type(value) not in (int, float) or not low <= value <= high:
        raise ValueError(f"Value must be between {low} and {high}.")
    if not iface.set_current_value(float(value)):
        raise ValueError("The application did not accept the value.")
    return iface.get_current_value()


def at_act(nodes, request):
    """Run one of: invoke, type, set, read. `nodes` is a callable giving a fresh walk."""
    action = request["action"]
    node = at_one(nodes(), request)
    if action == "invoke":
        at_invoke(node, request["operation"])
        return "Application accepted the action. Read the tree to verify its effect."
    if action == "type":
        at_type(node, request["text"], request.get("append") is True)
        return "Text entered."
    if action == "set":
        return f"Value is now {at_set(node, request['value'])}."
    if action == "read":
        text = at_text(node, 4000)
        if text is None:
            raise ValueError("Element has no readable text.")
        return text
    raise ValueError("Unknown action.")
