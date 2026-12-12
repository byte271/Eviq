import assert from "node:assert/strict";
import { test } from "node:test";
import { selectKey } from "./src/select-keys.ts";

test("combobox opens at the current selection, moves, and commits with the keyboard", () => {
  assert.deepEqual(selectKey("Enter", false, 1, 3), { action: "move", index: 1 });
  assert.deepEqual(selectKey("ArrowDown", true, 1, 3), { action: "move", index: 2 });
  assert.deepEqual(selectKey("ArrowDown", true, 2, 3), { action: "move", index: 2 });
  assert.deepEqual(selectKey(" ", true, 2, 3), { action: "choose", index: 2 });
  assert.deepEqual(selectKey("Home", true, 2, 3), { action: "move", index: 0 });
  assert.deepEqual(selectKey("End", true, 0, 3), { action: "move", index: 2 });
});

test("escape dismisses only an open list and tab never traps focus", () => {
  assert.deepEqual(selectKey("Escape", true, 0, 3), { action: "dismiss" });
  assert.equal(selectKey("Escape", false, 0, 3), undefined);
  assert.deepEqual(selectKey("Tab", true, 0, 3), { action: "blur" });
});
