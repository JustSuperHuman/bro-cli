import { test } from "node:test";
import assert from "node:assert/strict";
import {
  byAttention,
  focusable,
  groupProjects,
  matches,
  mood,
  needsKey,
  textSize,
  pairingToken,
  stepsSummary,
  thinking,
  upsert,
} from "../src/model.ts";

const shell = {
  id: "shell",
  projectId: "a",
  title: "PowerShell",
  cwd: "C:\\dev\\more",
  status: "running",
  createdAt: "1",
  updatedAt: "4",
};
const chat = {
  ...shell,
  id: "chat",
  title: "Design",
  agent: "claude",
  createdAt: "3",
  attention: { state: "working" },
  recap: { text: "Changed the settings" },
};
test("groups use project identity, not the session’s current folder, and retain recents", () => {
  const groups = groupProjects(
    [
      { id: "a", cwd: "C:\\dev", name: "App" },
      { id: "b", cwd: "/old", name: "Old" },
    ],
    [chat, shell, { ...shell, id: "other", projectId: null, cwd: "/tmp/test" }],
  );
  assert.deepEqual(
    groups.map((p) => [p.name, p.sessions.map((s) => s.id)]),
    [
      ["App", ["shell", "chat"]],
      ["Old", []],
      ["test", ["other"]],
    ],
  );
  assert.equal(focusable(chat), true);
  assert.equal(focusable(shell), false);
  assert.equal(focusable({ ...chat, agent: "pi" }), false);
  assert.equal(matches(chat, "settings"), true);
  assert.equal(matches(chat, "power"), false);
});
test("attention, updates, and blocked sessions without insights", () => {
  const waiting = { ...shell, id: "waiting", agentActivity: "awaiting" };
  const list = upsert([shell, chat], waiting);
  assert.deepEqual(
    list.sort(byAttention).map((s) => s.id),
    ["waiting", "chat", "shell"],
  );
  assert.equal(upsert(list, { ...chat, title: "new" }).length, 3);
  assert.equal(mood({ ...chat, attention: { state: "working", limit: { title: "Limit" } } }), "blocked");
  assert.equal(mood({ ...chat, status: "exited" }), "exited");
});
test("pairing links and tokens", () => {
  assert.equal(pairingToken("  abc123  "), "abc123");
  assert.equal(pairingToken("http://host/?token=abc%2B1"), "abc+1");
  assert.equal(pairingToken("https://host/?access_token=abc"), "abc");
  assert.equal(pairingToken("https://host/"), "");
});
test("step groups use live labels and count changes", () => {
  assert.equal(
    stepsSummary([{ kind: "read" }, { kind: "edit" }, { kind: "create" }]),
    "Read a file · Changed 2 files",
  );
  assert.equal(
    stepsSummary([{ kind: "read" }, { kind: "run", state: "running", label: "Testing" }]),
    "Testing…",
  );
  assert.equal(
    stepsSummary([{ kind: "run", state: "running", label: "Testing", at: 1000 }], true, 66000),
    "Testing · 1m 05s",
  );
  assert.equal(
    thinking({ items: [{ at: 2000 }], thought: { at: 500, text: "Old heading" } }, undefined, 47000),
    "Deep in thought · 45s",
  );
});

test("a visit keeps its key whatever the other computer says about the connection", () => {
  assert.equal(needsKey({ local: true }, true), true);
  assert.equal(needsKey({ webAccount: "a@example.com" }, true), true);
  assert.equal(needsKey({ local: true }, false), false);
  assert.equal(needsKey({ webAccount: "a@example.com" }, false), false);
  assert.equal(needsKey({}, false), true);
});

test("a terminal larger than its place shrinks its text until all of it shows", () => {
  assert.equal(textSize({ cols: 140, rows: 44 }, { cols: 140, rows: 44 }), 13);
  assert.equal(textSize({ cols: 140, rows: 44 }, { cols: 120, rows: 40 }), 13);
  assert.equal(textSize({ cols: 140, rows: 44 }, { cols: 140, rows: 50 }), 11.25);
  assert.equal(textSize({ cols: 60, rows: 44 }, { cols: 120, rows: 40 }), 10);
});
