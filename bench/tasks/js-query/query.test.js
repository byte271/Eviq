import { test } from "node:test";
import assert from "node:assert/strict";
import { parseQuery, stringifyQuery } from "./query.js";

test("plus is a space", () => {
  assert.deepEqual(parseQuery("q=hello+world"), { q: "hello world" });
});

test("repeated keys collect in order", () => {
  assert.deepEqual(parseQuery("?t=a&t=b&x=1"), { t: ["a", "b"], x: "1" });
});

test("equals inside a value is kept", () => {
  assert.deepEqual(parseQuery("expr=a=b"), { expr: "a=b" });
});

test("key without a value", () => {
  assert.deepEqual(parseQuery("flag&x=1"), { flag: "", x: "1" });
});

test("percent escapes are decoded", () => {
  assert.deepEqual(parseQuery("name=J%C3%BCrgen"), { name: "Jürgen" });
});

test("stringify repeats array keys", () => {
  assert.equal(stringifyQuery({ t: ["a", "b"], q: "x y" }), "t=a&t=b&q=x%20y");
});

test("round trip", () => {
  const o = { t: ["a b", "c"], k: "v=w" };
  assert.deepEqual(parseQuery(stringifyQuery(o)), o);
});
