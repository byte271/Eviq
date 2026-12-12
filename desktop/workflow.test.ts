import assert from "node:assert/strict";
import { test } from "node:test";
import { approvalLabel, composerKey, ecosystemFor, workflowCommand } from "./src/workflow.ts";

test("Claude Code and Codex recognize only their own desktop commands", () => {
  assert.deepEqual(workflowCommand("claude-code", "/resume previous"), { action: "resume", id: "previous" });
  assert.deepEqual(workflowCommand("claude-code", "/clear"), { action: "clear" });
  assert.deepEqual(workflowCommand("codex", "/model local"), { action: "model", name: "local" });
  assert.deepEqual(workflowCommand("codex", "/approvals"), { action: "approvals" });
  assert.equal(workflowCommand("cursor", "/clear"), undefined);
  assert.equal(workflowCommand("claude-code", "/model local"), undefined);
  assert.equal(approvalLabel("codex"), "On request");
  assert.equal(approvalLabel("claude-code"), "Confirm changes");
});

test("profile shortcuts preserve plain Enter and IME input", () => {
  const event = { key: "Enter", altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, isComposing: false };
  for (const choice of ["Claude Code", "Codex", "Cursor", "OpenCode", "Gemini CLI", "None of these"]) {
    assert.equal(composerKey(ecosystemFor(choice), event), "send");
    assert.equal(composerKey(ecosystemFor(choice), { ...event, isComposing: true }), undefined);
  }
  assert.equal(composerKey("claude-code", { ...event, altKey: true }), "newline");
  assert.equal(composerKey("codex", { ...event, key: "j", ctrlKey: true }), "newline");
});
