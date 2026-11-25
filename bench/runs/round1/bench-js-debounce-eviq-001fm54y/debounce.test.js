import { test } from "node:test";
import assert from "node:assert/strict";
import { debounce } from "./debounce.js";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

test("fires once after the last call", async () => {
  const calls = [];
  const f = debounce((v) => calls.push(v), 40);
  f(1);
  f(2);
  f(3);
  await sleep(90);
  assert.deepEqual(calls, [3]);
});

test("fires again after a quiet gap", async () => {
  const calls = [];
  const f = debounce((v) => calls.push(v), 30);
  f("a");
  await sleep(80);
  f("b");
  await sleep(80);
  assert.deepEqual(calls, ["a", "b"]);
});

test("a call inside the window restarts the timer", async () => {
  const calls = [];
  const f = debounce((v) => calls.push(v), 50);
  f(1);
  await sleep(30);
  f(2); // 30 ms in: timer must restart, not fire at 50 ms
  await sleep(35);
  assert.deepEqual(calls, []); // nothing yet
  await sleep(40);
  assert.deepEqual(calls, [2]);
});

test("cancel stops a pending call", async () => {
  const calls = [];
  const f = debounce((v) => calls.push(v), 20);
  f(1);
  f.cancel();
  await sleep(60);
  assert.deepEqual(calls, []);
});
