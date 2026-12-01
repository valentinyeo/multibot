import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import worker, { SidebarSync } from "./sync-worker.mjs";

const empty = () => ({ schema_version: 1, hosts: {}, workspaces: {}, groups: {}, session_meta: {}, favorites: {}, inbox_splits: null, favicon_hashes: {} });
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
