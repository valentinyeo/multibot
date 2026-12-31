import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import worker, { SidebarSync, merge } from "./sync-worker.mjs";

const empty = () => ({ schema_version: 1, hosts: {}, workspaces: {}, groups: {}, session_meta: {}, favorites: {}, inbox_splits: null, section_collapse: null, unread_boundaries: {}, waiting_sessions: {}, inbox_excluded: {}, favicon_hashes: {} });
const entity = (id, value, clock = 100) => ({ id, updated_at_ms: clock, deleted_at_ms: null, value });
const host = label => ({ label, hostname: `${label}.example.com`, user: "dev", port: 22, auto_deploy: true });
const call = (object, path = "/v1/multibot/sync", method = "GET", body) => object.fetch(new Request(`https://sync.example${path}`, { method, body: body === undefined ? undefined : typeof body === "string" || body instanceof Uint8Array ? body : JSON.stringify(body) }));

class Storage {
  constructor(data = new Map()) { this.data = data; this.tail = Promise.resolve(); }
  async get(key) { return structuredClone(this.data.get(key)); }
  async put(key, value) {
    const entries = typeof key === "string" ? [[key, value]] : Object.entries(key);
    for (const [key, value] of entries) {
      if (value instanceof Uint8Array) assert.ok(value.byteLength <= 128 * 1024, "Durable Object value size");
      this.data.set(key, structuredClone(value));
    }
  }
  async delete(key) { this.data.delete(key); }
  transaction(fn) {
    const result = this.tail.then(async () => {
      const transaction = new Storage(structuredClone(this.data));
      const result = await fn(transaction);
      this.data = transaction.data;
      return result;
    });
    this.tail = result.catch(() => {});
    return result;
  }
}

function object() { return new SidebarSync({ storage: new Storage() }); }

test("atomic stale PUTs retain independent edits and tombstones after restart", async () => {
  const instance = object();
  assert.deepEqual(await (await call(instance)).json(), empty());
  const a = empty(), b = empty();
  a.hosts.a = entity("a", host("a"));
  b.hosts.b = entity("b", host("b"));
  await Promise.all([call(instance, undefined, "PUT", a), call(instance, undefined, "PUT", b)]);
  let state = await (await call(instance)).json();
  assert.deepEqual(Object.keys(state.hosts).sort(), ["a", "b"]);
  const deletion = empty();
  deletion.hosts.a = { id: "a", updated_at_ms: 100, deleted_at_ms: 101, value: null };
  await call(instance, undefined, "PUT", deletion);
  await call(instance, undefined, "PUT", a);
  const restarted = new SidebarSync({ storage: instance.storage });
  state = await (await call(restarted)).json();
  assert.equal(state.hosts.a.deleted_at_ms, 101);
  assert.equal(state.hosts.b.value.hostname, "b.example.com");
});

test("section collapse and per-session Inbox edits converge across stale devices and restart", async () => {
  const a = empty(), b = empty();
  a.section_collapse = entity("section_collapse", { pinned: true, recents: true, rooms: true });
  a.unread_boundaries.read = entity("read", { last_read_assistant_id: "message-1", last_read_ms: 90, manual_unread: false });
  b.unread_boundaries.unread = entity("unread", { manual_unread: true });
  b.waiting_sessions.wait = entity("wait", { archived_at_ms: 95, last_activity_ms: 90, last_assistant_id: "message-2", was_unread: true, quiet_at_archive: true, approval_at_archive: true });
  b.inbox_excluded.done = entity("done", true);
  const forward = object(), reverse = object();
  for (const [instance, snapshots] of [[forward, [a, b]], [reverse, [b, a]]]) {
    for (const snapshot of snapshots) assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  }
  const state = await (await call(new SidebarSync({ storage: forward.storage }))).json();
  assert.deepEqual(await (await call(reverse)).json(), state);
  assert.deepEqual(state.section_collapse.value, { pinned: true, recents: true, rooms: true });
  assert.deepEqual(state.unread_boundaries.read.value, a.unread_boundaries.read.value);
  assert.deepEqual(state.unread_boundaries.unread.value, { last_read_assistant_id: null, last_read_ms: 0, manual_unread: true });
  assert.deepEqual(state.waiting_sessions.wait.value, b.waiting_sessions.wait.value);
  assert.equal(state.inbox_excluded.done.value, true);
  const removed = empty();
  for (const [collection, key] of [["unread_boundaries", "read"], ["waiting_sessions", "wait"], ["inbox_excluded", "done"]]) {
    removed[collection][key] = { id: key, updated_at_ms: 100, deleted_at_ms: 101, value: null };
  }
  removed.section_collapse = entity("section_collapse", { pinned: false, recents: false, rooms: false }, 101);
  assert.equal((await call(forward, undefined, "PUT", removed)).status, 200);
  await call(forward, undefined, "PUT", a);
  await call(forward, undefined, "PUT", b);
  const final = await (await call(new SidebarSync({ storage: forward.storage }))).json();
  assert.deepEqual(final.section_collapse.value, { pinned: false, recents: false, rooms: false });
  for (const [collection, key] of [["unread_boundaries", "read"], ["waiting_sessions", "wait"], ["inbox_excluded", "done"]]) {
    assert.deepEqual(final[collection][key], removed[collection][key]);
  }
  assert.deepEqual(final.unread_boundaries.unread, state.unread_boundaries.unread);
  b.waiting_sessions.wait.updated_at_ms = 102;
  b.inbox_excluded.done.updated_at_ms = 102;
  const recreated = await (await call(forward, undefined, "PUT", b)).json();
  assert.equal(recreated.waiting_sessions.wait.deleted_at_ms, null);
  assert.equal(recreated.inbox_excluded.done.value, true);
});

test("older v1 clients and stored snapshots may omit all four new fields", async () => {
  const old = empty();
  for (const field of ["section_collapse", "unread_boundaries", "waiting_sessions", "inbox_excluded"]) delete old[field];
  const instance = object();
  const bytes = new TextEncoder().encode(JSON.stringify(old));
  await instance.storage.put({ "snapshot-count": 1, "snapshot:0": bytes });
  assert.deepEqual(await (await call(instance)).json(), empty());
  const current = empty();
  current.section_collapse = entity("section_collapse", { recents: true });
  current.unread_boundaries.a = entity("a", {});
  current.waiting_sessions.b = entity("b", { archived_at_ms: 100 });
  current.inbox_excluded.c = entity("c", true);
  assert.equal((await call(instance, undefined, "PUT", current)).status, 200);
  const before = await (await call(instance)).json();
  assert.deepEqual(before.section_collapse.value, { pinned: false, recents: true, rooms: false });
  assert.deepEqual(before.unread_boundaries.a.value, { last_read_assistant_id: null, last_read_ms: 0, manual_unread: null });
  assert.deepEqual(before.waiting_sessions.b.value, { archived_at_ms: 100, last_activity_ms: 0, last_assistant_id: null, was_unread: false, quiet_at_archive: false, approval_at_archive: false });
  assert.deepEqual(await (await call(instance, undefined, "PUT", old)).json(), before);
});

test("Inbox and collapse validation rejects unknown fields, types, IDs and missing live values", async () => {
  const instance = object();
  for (const mutate of [
    state => { state.section_collapse = entity("wrong", {}); },
    state => { state.section_collapse = entity("section_collapse", null); },
    state => { state.section_collapse = entity("section_collapse", { title: "CHAT CONTENT" }); },
    state => { state.section_collapse = entity("section_collapse", { pinned: 1 }); },
    state => { state.unread_boundaries.a = entity("wrong", {}); },
    state => { state.unread_boundaries.a = entity("a", null); },
    state => { state.unread_boundaries.a = entity("a", { text: "CHAT CONTENT" }); },
    state => { state.unread_boundaries.a = entity("a", { manual_unread: "true" }); },
    state => { state.unread_boundaries.a = entity("a", { last_read_ms: -1 }); },
    state => { state.waiting_sessions.a = entity("wrong", { archived_at_ms: 0 }); },
    state => { state.waiting_sessions.a = entity("a", null); },
    state => { state.waiting_sessions.a = entity("a", {}); },
    state => { state.waiting_sessions.a = entity("a", { archived_at_ms: 0, identity_file: "/private/key" }); },
    state => { state.waiting_sessions.a = entity("a", { archived_at_ms: 0, quiet_at_archive: "true" }); },
    state => { state.inbox_excluded.a = entity("wrong", true); },
    state => { state.inbox_excluded.a = entity("a", null); },
    state => { state.inbox_excluded.a = entity("a", "true"); },
  ]) {
    const state = empty(); mutate(state);
    assert.equal((await call(instance, undefined, "PUT", state)).status, 400);
    assert.deepEqual(await (await call(instance)).json(), empty());
  }
});

test("equal-clock Inbox ties normalize to Rust field order and deletes win", async () => {
  const a = empty(), b = empty();
  a.section_collapse = entity("section_collapse", { recents: true });
  b.section_collapse = entity("section_collapse", { pinned: true });
  a.unread_boundaries.a = entity("a", { last_read_assistant_id: "message-1", manual_unread: true });
  b.unread_boundaries.a = entity("a", { last_read_assistant_id: "message-2", manual_unread: false });
  a.waiting_sessions.a = entity("a", { archived_at_ms: 100, approval_at_archive: true });
  b.waiting_sessions.a = entity("a", { archived_at_ms: 100, quiet_at_archive: true });
  a.inbox_excluded.a = entity("a", false);
  b.inbox_excluded.a = entity("a", true);
  const forward = object(), reverse = object();
  for (const [instance, snapshots] of [[forward, [a, b]], [reverse, [b, a]]]) {
    for (const snapshot of snapshots) assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  }
  const state = await (await call(forward)).json();
  assert.deepEqual(await (await call(reverse)).json(), state);
  assert.deepEqual(state.section_collapse.value, { pinned: true, recents: false, rooms: false });
  assert.equal(state.unread_boundaries.a.value.last_read_assistant_id, "message-2");
  assert.equal(state.waiting_sessions.a.value.quiet_at_archive, true);
  assert.equal(state.inbox_excluded.a.value, true);
  const deletion = empty();
  deletion.section_collapse = { ...state.section_collapse, deleted_at_ms: 100, value: null };
  for (const collection of ["unread_boundaries", "waiting_sessions", "inbox_excluded"]) deletion[collection].a = { id: "a", updated_at_ms: 100, deleted_at_ms: 100, value: null };
  assert.equal((await call(forward, undefined, "PUT", deletion)).status, 200);
  const deleted = await (await call(forward, undefined, "PUT", state)).json();
  assert.equal(deleted.section_collapse.value, null);
  for (const collection of ["unread_boundaries", "waiting_sessions", "inbox_excluded"]) assert.equal(deleted[collection].a.value, null);
});

test("icons are bounded, hashed, scoped and uploaded before the manifest", async () => {
  const instance = object();
  const icon = new Uint8Array(await readFile(new URL("../crates/multibot-desktop/src/test_fixtures/favicon-red.png", import.meta.url)));
  const hash = Buffer.from(await crypto.subtle.digest("SHA-256", icon)).toString("hex");
  const path = `/v1/multibot/favicons/${hash}`;
  const snapshot = empty();
  snapshot.favicon_hashes["custom.png"] = hash;
  assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 400);
  assert.equal((await call(instance, path)).status, 404);
  assert.equal((await call(instance, path, "PUT", icon)).status, 204);
  assert.equal((await call(instance, path, "PUT", icon)).status, 204);
  assert.deepEqual(new Uint8Array(await (await call(instance, path)).arrayBuffer()), icon);
  assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  assert.equal((await call(object(), path)).status, 404);
  assert.equal((await call(instance, path, "PUT", new Uint8Array(65537))).status, 413);
  assert.equal((await call(instance, path, "PUT", new Uint8Array(10))).status, 400);
});

test("schema rejects credentials, transcripts, unsafe paths and future versions without mutations", async () => {
  const instance = object();
  for (const mutate of [
    state => { state.schema_version = 2; },
    state => { state.identity_file = "PRIVATE KEY"; },
    state => { state.hosts.vps = entity("vps", { ...host("vps"), identity_file: "PRIVATE KEY" }); },
    state => { state.session_meta.session = entity("session", { transcript: "CHAT CONTENT" }); },
    state => { state.favicon_hashes["../outside"] = "a".repeat(64); },
    state => { state.hosts.mismatch = entity("wrong", host("wrong")); },
    state => { state.hosts.vps = entity("vps", null); },
  ]) {
    const state = empty(); mutate(state);
    assert.equal((await call(instance, undefined, "PUT", state)).status, 400);
    assert.deepEqual(await (await call(instance)).json(), empty());
  }
  assert.equal((await call(instance, undefined, "PUT", "{" )).status, 400);
  assert.equal((await call(instance, undefined, "PUT", "x".repeat(4 * 1024 * 1024 + 1))).status, 413);
});

test("workspace browser profiles round-trip, default older snapshots to shared and reject non-booleans", async () => {
  const instance = object();
  const snapshot = empty();
  snapshot.workspaces.inne = entity("inne", { id: "inne", name: "inne", own_browser_profile: true });
  snapshot.workspaces.shared = entity("shared", { id: "shared", name: "shared" });
  const response = await call(instance, undefined, "PUT", snapshot);
  assert.equal(response.status, 200);
  const state = await response.json();
  assert.equal(state.workspaces.inne.value.own_browser_profile, true);
  assert.equal(state.workspaces.shared.value.own_browser_profile, false);
  assert.deepEqual(Object.keys(state.workspaces.inne.value), [
    "favicon", "id", "name", "color", "archived", "snoozed", "snoozed_until_ms", "position", "last_active_session", "own_browser_profile",
  ]);
  const restarted = new SidebarSync({ storage: instance.storage });
  assert.deepEqual(await (await call(restarted)).json(), state);
  for (const value of ["true", 1, null, {}, []]) {
    snapshot.workspaces.inne.value.own_browser_profile = value;
    assert.equal((await call(restarted, undefined, "PUT", snapshot)).status, 400);
    assert.deepEqual(await (await call(restarted)).json(), state);
  }
  snapshot.workspaces.inne.value.own_browser_profile = false;
  snapshot.workspaces.inne.updated_at_ms++;
  const toggled = await (await call(restarted, undefined, "PUT", snapshot)).json();
  assert.equal(toggled.workspaces.inne.value.own_browser_profile, false);

  const old = empty();
  old.workspaces.inne = entity("inne", { id: "inne", name: "inne" });
  const stored = object();
  await stored.storage.put({ "snapshot-count": 1, "snapshot:0": new TextEncoder().encode(JSON.stringify(old)) });
  assert.equal((await (await call(stored)).json()).workspaces.inne.value.own_browser_profile, false);
});

test("canonical ties normalize defaults, compare UTF-8 and safely handle prototype-like IDs", async () => {
  const instance = object();
  const a = empty(), b = empty();
  a.workspaces.same = entity("same", { id: "same", name: "\uE000" });
  b.workspaces.same = entity("same", { id: "same", name: "😀", folders: [], archived: false });
  a.hosts = JSON.parse('{"__proto__":{"id":"__proto__","updated_at_ms":100,"deleted_at_ms":null,"value":{"label":"__proto__","hostname":"safe","user":"dev","port":22,"auto_deploy":true}}}');
  assert.equal((await call(instance, undefined, "PUT", a)).status, 200);
  assert.equal((await call(instance, undefined, "PUT", b)).status, 200);
  let state = await (await call(instance)).json();
  assert.equal(state.workspaces.same.value.name, "😀");
  assert.equal(state.hosts.__proto__.value.hostname, "safe");
  const other = object();
  await call(other, undefined, "PUT", b);
  await call(other, undefined, "PUT", a);
  assert.deepEqual(await (await call(other)).json(), state);
  b.workspaces.same = { id: "same", updated_at_ms: 100, deleted_at_ms: 100, value: null };
  await call(instance, undefined, "PUT", b);
  state = await (await call(instance)).json();
  assert.equal(state.workspaces.same.value, null);
});

test("chunked snapshots fit Durable Object storage and survive recreation", async () => {
  const instance = object();
  const snapshot = empty();
  for (let i = 0; i < 2000; i++) {
    const id = `server-${i}`;
    snapshot.hosts[id] = entity(id, host(id));
  }
  assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  const restarted = new SidebarSync({ storage: instance.storage });
  assert.equal(Object.keys((await (await call(restarted)).json()).hosts).length, 2000);
});

test("authentication fails closed, ignores caller identity and isolates accounts", async () => {
  const objects = new Map();
  const env = {
    AUTH: { fetch: async (_url, options) => {
      const token = options.headers.Authorization;
      if (!token || token === "Bearer invalid") return new Response(null, { status: 401 });
      return new Response(JSON.stringify({ sub: token }), { status: 200 });
    } },
    SYNC: {
      idFromName: sub => sub,
      get: sub => { if (!objects.has(sub)) objects.set(sub, object()); return objects.get(sub); },
    },
  };
  const request = (token, method = "GET", body) => new Request("https://sync.example/v1/multibot/sync", {
    method, headers: { ...(token ? { Authorization: `Bearer ${token}` } : {}), "X-Account-ID": "victim" }, body: body === undefined ? undefined : JSON.stringify(body),
  });
  assert.equal((await worker.fetch(request(), env)).status, 401);
  assert.equal((await worker.fetch(request("invalid"), env)).status, 401);
  const snapshot = empty(); snapshot.hosts.a = entity("a", host("a"));
  assert.equal((await worker.fetch(request("a", "PUT", snapshot), env)).status, 200);
  assert.equal(Object.keys((await (await worker.fetch(request("b"), env)).json()).hosts).length, 0);
  env.AUTH.fetch = async () => new Response(null, { status: 503 });
  assert.equal((await worker.fetch(request("a"), env)).status, 503);
  assert.equal((await worker.fetch(request("a"), {})).status, 503);
});

test("Inbox split order and the General and Proactive switches are optional and keep their shape", async () => {
  const instance = object();
  const older = empty();
  older.inbox_splits = entity("inbox_splits", { frequent: false });
  assert.equal((await call(instance, undefined, "PUT", older)).status, 200);
  assert.deepEqual((await (await call(instance)).json()).inbox_splits.value, { frequent: false, favorites: true, all: true, frequent_first: true });
  const ordered = empty();
  ordered.inbox_splits = entity("inbox_splits", { frequent: true, favorites: true, all: true, frequent_first: false, general: false, proactive: false, split_order: ["__all__", "general", "__frequent__"] }, 200);
  assert.equal((await call(instance, undefined, "PUT", ordered)).status, 200);
  assert.deepEqual((await (await call(instance)).json()).inbox_splits.value, ordered.inbox_splits.value);
  for (const value of [{ general: "false" }, { proactive: "false" }, { split_order: "__all__" }, { split_order: [1] }]) {
    const bad = empty();
    bad.inbox_splits = entity("inbox_splits", value, 300);
    assert.equal((await call(instance, undefined, "PUT", bad)).status, 400);
  }
});

test("indefinite hibernation round-trips, defaults older session metadata to timed and rejects non-booleans", async () => {
  const instance = object();
  const snapshot = empty();
  snapshot.session_meta.sleeping = entity("sleeping", { hibernated_indefinitely: true, hibernate_wake_on_reply: false });
  snapshot.session_meta.older = entity("older", { pinned: true });
  const response = await call(instance, undefined, "PUT", snapshot);
  assert.equal(response.status, 200);
  const state = await response.json();
  assert.equal(state.session_meta.sleeping.value.hibernated_indefinitely, true);
  assert.equal(state.session_meta.older.value.hibernated_indefinitely, false);
  for (const value of ["true", 1, null, {}, []]) {
    snapshot.session_meta.sleeping.value.hibernated_indefinitely = value;
    assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 400);
    assert.deepEqual(await (await call(instance)).json(), state);
  }
});

test("AUTH_PATH /v1/me uses the device identity, isolates accounts and refuses device-less tokens", async () => {
  const objects = new Map();
  const seen = [];
  const env = {
    AUTH_PATH: "/v1/me",
    AUTH: { fetch: async (url, options) => {
      seen.push(url);
      const token = options.headers.Authorization;
      if (token === "Bearer expired") return new Response(null, { status: 401 });
      if (token === "Bearer service") return new Response(JSON.stringify({ account: "acc-service", device_id: null }), { status: 200 });
      return new Response(JSON.stringify({ account: token === "Bearer a" ? "acc-a" : "acc-b", device_id: "device-1" }), { status: 200 });
    } },
    SYNC: {
      idFromName: sub => sub,
      get: sub => { if (!objects.has(sub)) objects.set(sub, object()); return objects.get(sub); },
    },
  };
  const request = (token, method = "GET", body) => new Request("https://sync.example/v1/multibot/sync", {
    method, headers: { Authorization: `Bearer ${token}` }, body: body === undefined ? undefined : JSON.stringify(body),
  });
  const snapshot = empty(); snapshot.hosts.a = entity("a", host("a"));
  assert.equal((await worker.fetch(request("a", "PUT", snapshot), env)).status, 200);
  assert.equal((await worker.fetch(request("a"), env)).status, 200);
  assert.equal(Object.keys((await (await worker.fetch(request("a"), env)).json()).hosts).length, 1);
  assert.equal(Object.keys((await (await worker.fetch(request("b"), env)).json()).hosts).length, 0);
  assert.deepEqual([...objects.keys()].sort(), ["acc-a", "acc-b"]);
  assert.equal((await worker.fetch(request("service"), env)).status, 403);
  assert.equal((await worker.fetch(request("expired"), env)).status, 401);
  assert.ok(seen.every(url => url === "https://account.internal/v1/me"));
});

test("workspace profile override omits false, round-trips true and rejects non-booleans", async () => {
  const instance = object();
  const snapshot = empty();
  snapshot.workspaces.plain = entity("plain", { id: "plain", name: "Plain" });
  snapshot.workspaces.shared = entity("shared", { id: "shared", name: "Shared", own_browser_profile: true, own_browser_profile_overridden: false });
  snapshot.workspaces.dedicated = entity("dedicated", { id: "dedicated", name: "Dedicated", own_browser_profile_overridden: true }, 200);
  assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  const state = await (await call(instance)).json();
  assert.equal(Object.hasOwn(state.workspaces.plain.value, "own_browser_profile_overridden"), false);
  assert.equal(Object.hasOwn(state.workspaces.shared.value, "own_browser_profile_overridden"), false);
  assert.equal(state.workspaces.shared.value.own_browser_profile, true);
  assert.equal(state.workspaces.dedicated.value.own_browser_profile_overridden, true);
  for (const value of ["true", 1, null]) {
    snapshot.workspaces.dedicated.value.own_browser_profile_overridden = value;
    assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 400);
    assert.deepEqual(await (await call(instance)).json(), state);
  }
});

test("woke_at_ms defaults to null, round-trips a Unix ms timestamp and rejects non-integers", async () => {
  const instance = object();
  const snapshot = empty();
  snapshot.session_meta.never = entity("never", { pinned: true });
  snapshot.session_meta.woke = entity("woke", { woke_at_ms: 1723456789012 });
  assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 200);
  const state = await (await call(instance)).json();
  assert.equal(state.session_meta.never.value.woke_at_ms, null);
  assert.equal(state.session_meta.woke.value.woke_at_ms, 1723456789012);
  for (const value of [-1, 1.5, "1723456789012"]) {
    snapshot.session_meta.woke.value.woke_at_ms = value;
    assert.equal((await call(instance, undefined, "PUT", snapshot)).status, 400);
    assert.deepEqual(await (await call(instance)).json(), state);
  }
});

const session = (clock, value) => {
  const state = empty();
  state.session_meta.chat = entity("chat", value, clock);
  return state;
};
const put = async (instance, state) => {
  const response = await call(instance, undefined, "PUT", state);
  assert.equal(response.status, 200);
  return (await response.json()).session_meta.chat;
};

test("workspace move clock is optional, round-trips and rejects non-integers", async () => {
  const instance = object();
  const older = await put(instance, session(100, { workspace_id: "a" }));
  assert.equal(Object.hasOwn(older.value, "workspace_updated_at_ms"), false);
  assert.equal((await put(instance, session(200, { workspace_id: "b", workspace_updated_at_ms: 200 }))).value.workspace_updated_at_ms, 200);
  for (const value of [-1, 1.5, "200", null]) {
    assert.equal((await call(instance, undefined, "PUT", session(300, { workspace_updated_at_ms: value }))).status, 400);
  }
});

test("newer activity from another device never undoes a workspace move in either order", async () => {
  const moved = session(1000, { workspace_id: "ws-hypertask-1", workspace_updated_at_ms: 1000, last_used_ms: 10, frequent_visits_ms: [10] });
  const visited = session(2000, { workspace_id: "general", workspace_updated_at_ms: 500, last_used_ms: 2000, last_input_ms: 1990, frequent_visits_ms: [2000] });
  for (const order of [[moved, visited], [visited, moved]]) {
    const instance = object();
    await put(instance, order[0]);
    const chat = await put(instance, order[1]);
    assert.equal(chat.updated_at_ms, 2000);
    assert.equal(chat.value.workspace_id, "ws-hypertask-1");
    assert.equal(chat.value.workspace_updated_at_ms, 1000);
    assert.equal(chat.value.last_used_ms, 2000);
    assert.equal(chat.value.last_input_ms, 1990);
    assert.deepEqual(chat.value.frequent_visits_ms, [10, 2000]);
  }
});

test("session merge is commutative, associative and idempotent with mixed workspace clocks", () => {
  const states = [];
  for (const updated of [100, 200]) for (const clock of [undefined, 50, 100, 150]) for (const [workspace_id, pinned] of [["a", true], ["b", false], [null, true]]) {
    const value = { workspace_id, workspace_source: "manual", pinned, group_id: null, last_used_ms: updated, last_input_ms: null, frequent_visits_ms: [updated] };
    if (clock !== undefined) value.workspace_updated_at_ms = clock;
    states.push(session(updated, value));
  }
  for (const a of states) {
    assert.deepEqual(merge(a, a), merge(a, empty()));
    for (const b of states) {
      const ab = merge(a, b);
      assert.deepEqual(ab, merge(b, a));
      for (const c of states) assert.deepEqual(merge(ab, c), merge(a, merge(b, c)));
    }
  }
});

test("a phone move that copies the old workspace clock and section still sticks", async () => {
  const instance = object();
  const desktop = session(1000, { workspace_id: "ws-hypertask-1", group_id: "grp-2", workspace_updated_at_ms: 1000 });
  desktop.groups["grp-2"] = entity("grp-2", { id: "grp-2", name: "Advisor", workspace_id: "ws-hypertask-1" });
  const stored = await put(instance, desktop);

  const visited = await put(instance, session(1500, { ...stored.value, last_used_ms: 1500 }));
  assert.equal(visited.value.group_id, "grp-2");
  assert.equal(visited.value.workspace_updated_at_ms, 1000);

  const moved = await put(instance, session(2000, { ...visited.value, workspace_id: "general" }));
  assert.equal(moved.value.workspace_id, "general");
  assert.equal(moved.value.group_id, null);
  assert.equal(moved.value.workspace_updated_at_ms, 2001);
  assert.equal(moved.updated_at_ms, 2001);
  // The other device's stale copy, newer only through activity, cannot bring the section back.
  const stale = await put(instance, session(3000, { ...visited.value, last_used_ms: 3000 }));
  assert.equal(stale.value.workspace_id, "general");
  assert.equal(stale.value.group_id, null);
});
