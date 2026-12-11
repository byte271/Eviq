import assert from "node:assert/strict";
import { test } from "node:test";
import { outputLines } from "./src/tool-output.ts";

test("edit and read show line numbers without exposing anchors", () => {
  const sample = "12:07b|  Release note\r\n13:abc|\n…\n20:123|1:fff|literal\n";
  const expected = [
    { number: "12", text: "  Release note" },
    { number: "13", text: "" },
    { text: "…" },
    { number: "20", text: "1:fff|literal" },
  ];
  assert.deepEqual(outputLines("read", sample), expected);
  assert.deepEqual(outputLines("edit", "Edited notes.txt\n" + sample), [{ text: "Edited notes.txt" }, ...expected]);
  assert.deepEqual(outputLines("read", "notes.txt is empty"), [{ text: "notes.txt is empty" }]);
});

test("unrelated tool output is not interpreted as anchors", () => {
  assert.deepEqual(outputLines("shell", "12:07b|stdout"), [{ text: "12:07b|stdout" }]);
});
