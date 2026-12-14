import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";

// Exercise the shipped viewer's event handlers with a small DOM. No browser,
// user tab, or live pairing token is involved in these request-flow tests.
const source = (await readFile(new URL("../src/browser/viewer.js", import.meta.url), "utf8"))
  .replace(/^import .*;$/gm, "")
  .replace(/^export \{.*\};$/gm, "")
  .replace(/^export /gm, "");
class Element {
  hidden = true; disabled = false; open = false; textContent = ""; value = "";
  children = []; dataset = {}; style = { setProperty() {} }; listeners = {};
  setAttribute() {}
  addEventListener(name, fn) { this.listeners[name] = fn; }
  querySelector() { return this.detail ??= new Element(); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  showModal() { this.open = true; }
  close() { this.open = false; }
  blur() {}
  getBoundingClientRect() { return { width: 400, height: 300, left: 0, top: 0 }; }
}
const hiddenRequest = {
  tabId: 42, handoffId: "settings-one", broSessionId: "owner", phase: "requested",
  title: "Browser request", reason: "Clear the host cache in Edge.", viewerAvailable: false,
};
function fixture({ tab = hiddenRequest, query = "?tabId=42&handoffId=settings-one", resume, command } = {}) {
  const nodes = new Map(), calls = [], messages = [], timers = new Set();
  const sockets = [], listeners = {};
  const element = id => { if (!nodes.has(id)) nodes.set(id, new Element()); return nodes.get(id); };
  const document = { getElementById: element, createElement: () => new Element(), documentElement: new Element(), addEventListener() {} };
  const window = { addEventListener(name, fn) { listeners[name] = fn; }, ipc: { postMessage: value => messages.push(value) }, ReactNativeWebView: { postMessage: value => messages.push(JSON.parse(value).type) } };
  const context = vm.createContext({
    document, window, location: { href: "http://localhost/browser" + query, search: query, hash: "#token=fixture" },
    history: { replaceState() {} }, sessionStorage: { getItem() {}, setItem() {} },
    URL, URLSearchParams, AbortSignal, innerHeight: 800,
    ResizeObserver: class { observe() {} }, WebSocket: { OPEN: 1, CLOSED: 3 },
    Blob, Image: class { naturalWidth = 400; naturalHeight = 300; async decode() {} },
    getComputedStyle: () => ({ paddingLeft: "0", paddingRight: "0", paddingTop: "0", paddingBottom: "0" }),
    setTimeout(fn, ms) { const timer = setTimeout(fn, ms); timer.unref(); timers.add(timer); return timer; },
    clearTimeout,
    createBrowserPointer: () => ({ reset() {}, cancel() {}, setMode() {}, sync() {}, flush() {} }), browserPoint() {}, browserGeometry() {},
    connectBrowser() {
      assert.equal(tab.viewerAvailable, true);
      const socket = {
        readyState: 1, sent: [], send(text) { this.sent.push(JSON.parse(text)); },
        close() { this.readyState = 3; this.onclose?.(); },
        async paint() {
          await this.onmessage({data:JSON.stringify({ type:"frame", frame:{metadata:{}, sequence:1} })});
          await this.onmessage({data:new ArrayBuffer(1)});
        },
      };
      sockets.push(socket);
      return socket;
    },
    async fetch(_url, options) {
      const args = options.body && JSON.parse(options.body);
      calls.push(args ?? { action: "list" });
      if (!args) return { ok: true, json: async () => ({ tabs: tab ? [tab] : [] }) };
      if (command) return { ok:true, json: async () => command(args) };
      assert.equal(args.action, "resume", "manual handoff must not take a viewer lease");
      return resume ? resume(args) : { ok: true, json: async () => ({ ...args, phase: "agent" }) };
    },
  });
  vm.runInContext(source, context);
  assert.equal(messages.shift(), "ready");
  return { element, calls, messages, sockets, listeners, close: () => { for (const timer of timers) clearTimeout(timer); } };
}
async function until(check) {
  for (let i = 0; i < 100; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 2));
  }
  assert.fail("Viewer did not reach the expected state");
}

test("a protected-page handoff shows instructions and returns the exact request without capture", async t => {
  const f = fixture(); t.after(f.close);
  await until(() => !f.element("manual-handoff").hidden);
  assert.equal(f.element("manual-reason").textContent, hiddenRequest.reason);
  assert.equal(f.element("done").textContent, "Return control");
  assert.equal(f.element("done").disabled, false);
  assert.equal(f.element("connecting").hidden, true);
  assert.deepEqual(f.calls, [{ action: "list" }]);
  await f.element("done").onclick();
  assert.deepEqual(f.calls[1], { action: "resume", tabId: 42, handoffId: "settings-one" });
  assert.equal(f.element("manual-handoff").hidden, true);
  assert.equal(f.element("status").textContent, "Ready for the agent.");
  assert.deepEqual(f.messages, ["done"]);
});

test("failed Return control keeps the instructions available and can be retried", async t => {
  let attempts = 0;
  const f = fixture({ resume: async () => ++attempts === 1
    ? { ok: false, json: async () => ({ message: "This handoff changed. Refresh Bro and try again." }) }
    : { ok: true, json: async () => ({ ...hiddenRequest, phase: "agent" }) } });
  t.after(f.close);
  await until(() => !f.element("manual-handoff").hidden);
  await f.element("done").onclick();
  assert.equal(f.element("manual-handoff").hidden, false);
  assert.equal(f.element("done").disabled, false);
  assert.equal(f.element("retry").textContent, "Refresh request");
  assert.deepEqual(f.messages, []);
  await f.element("done").onclick();
  assert.deepEqual(f.messages, ["done"]);
});

test("leaving the instructions keeps the handoff waiting", async t => {
  const f = fixture(); t.after(f.close);
  await until(() => !f.element("manual-handoff").hidden);
  await f.element("leave").onclick();
  assert.deepEqual(f.calls, [{ action: "list" }]);
  assert.deepEqual(f.messages, ["close"]);
});

const tab = { ...hiddenRequest, viewerAvailable: true };
const opened = { ...tab, lease: "owned", phase: "human" };
const returned = { ...tab, phase: "agent" };
for (const lost of ["expired lease", "lost release response"]) {
  test(lost + " recovers via exact resume without waiting for another frame", async t => {
    const f = fixture({ tab, command(args) {
      if (args.action === "take") return opened;
      if (args.action === "release") {
        if (lost.startsWith("lost")) throw Error("Network reset");
        return { tabId:42, phase:"agent" };
      }
      return returned;
    } });
    t.after(f.close);
    await until(() => f.sockets.length);
    f.sockets[0].close();
    assert.equal(f.element("done").disabled, false);
    await Promise.all([f.element("done").onclick(), f.element("done").onclick()]);
    assert.deepEqual(f.calls.map(row => row.action), ["list", "take", "release", "resume"]);
    assert.deepEqual(f.calls.at(-1), { action:"resume", tabId:42, handoffId:tab.handoffId });
    assert.deepEqual(f.messages, ["done"]);
    f.listeners.pageshow();
    assert.equal(f.element("status").textContent, "Ready for the agent.");
  });
}

test("a live return waits for its exact input barrier before releasing once", async t => {
  const f = fixture({tab, command: args => args.action === "take" ? opened : returned});
  t.after(f.close);
  await until(() => f.sockets.length);
  const socket = f.sockets[0];
  await socket.paint();
  assert.equal(f.element("stage").dataset.live, "true");
  const finish = f.element("done").onclick();
  assert.equal(socket.sent.at(-1).type, "flush");
  assert.equal(f.calls.length, 2);
  await socket.onmessage({data:JSON.stringify({type:"flushed", id:socket.sent.at(-1).id})});
  await finish;
  assert.deepEqual(f.calls.slice(2), [{action:"release", lease:"owned", tabId:42, resume:true}]);
  assert.deepEqual(f.messages, ["done"]);
});

test("losing the barrier requires an explicit retry and never replays input", async t => {
  const f = fixture({tab, command: args => args.action === "take" ? opened : returned});
  t.after(f.close);
  await until(() => f.sockets.length);
  const socket = f.sockets[0];
  await socket.paint();
  const finish = f.element("done").onclick();
  socket.close();
  await finish;
  assert.deepEqual(f.messages, []);
  assert.equal(f.element("done").disabled, false);
  await f.element("done").onclick();
  assert.deepEqual(f.messages, ["done"]);
  assert.deepEqual(socket.sent.map(row => row.type), ["ack", "flush"]);
});

test("a foreground transition reopens only the same handoff once", async t => {
  const f = fixture({ tab, command: () => opened });
  t.after(f.close);
  await until(() => f.sockets.length);
  f.listeners.pagehide();
  f.listeners.pageshow();
  f.listeners.online();
  await new Promise(resolve => setTimeout(resolve, 525));
  assert.deepEqual(f.calls.filter(c => c.action === "take"), [f.calls[1], f.calls[1]]);
  assert.equal(f.calls[1].handoffId, tab.handoffId);
  assert.deepEqual(f.messages, []);
});

test("a reloaded viewer waits for the previous controller instead of taking its lease", async t => {
  const occupied = { ...tab, phase:"human" };
  const f = fixture({tab:occupied, command: () => opened});
  t.after(f.close);
  await until(() => f.element("status").textContent.includes("Waiting for the viewer"));
  assert.deepEqual(f.calls, [{action:"list"}]);
  assert.equal(f.sockets.length, 0);
  occupied.phase = "requested";
  await f.element("retry").onclick();
  assert.equal(f.sockets.length, 1);
  assert.equal(f.calls.at(-1).handoffId, tab.handoffId);
});

test("an unverified resume reply never dismisses a waiting handoff", async t => {
  const f = fixture({resume: async () => ({ok:true, json:async () => ({...returned,handoffId:"another"})})});
  t.after(f.close);
  await until(() => !f.element("manual-handoff").hidden);
  await f.element("done").onclick();
  assert.equal(f.element("done").disabled, false);
  assert.equal(f.element("manual-handoff").hidden, false);
  assert.deepEqual(f.messages, []);
});

test("a stale handoff link opens the picker instead of returning a newer request", async t => {
  const f = fixture({ query: "?tabId=42&handoffId=older" }); t.after(f.close);
  await until(() => f.element("tab-list").children.length > 0);
  assert.equal(f.element("manual-handoff").hidden, true);
  assert.equal(f.element("picker").open, true);
  assert.ok(f.calls.every(call => call.action === "list"));
  await f.element("tab-list").children[0].listeners.click();
  assert.equal(f.element("manual-handoff").hidden, false);
});
