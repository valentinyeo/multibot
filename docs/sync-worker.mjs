// Standalone module Worker. Bind SYNC to SidebarSync and AUTH to the account service.
import schema from "./sync-schema.json" with { type: "json" };

const MAX_SNAPSHOT = 4 * 1024 * 1024;
const MAX_ICON = 64 * 1024;
const MAX_VISITS = 128; // FREQUENT_MAX_VISITS in crates/multibot-core/src/workspaces.rs
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const collections = ["hosts", "workspaces", "groups", "session_meta", "favorites", "unread_boundaries", "waiting_sessions", "inbox_excluded"];
const empty = () => ({ schema_version: 1, hosts: {}, workspaces: {}, groups: {}, session_meta: {}, favorites: {}, inbox_splits: null, section_collapse: null, unread_boundaries: {}, waiting_sessions: {}, inbox_excluded: {}, favicon_hashes: {} });
const json = (value, status = 200) => new Response(JSON.stringify(value), { status, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });

async function boundedBody(request, limit) {
  if (Number(request.headers.get("Content-Length")) > limit) throw new RangeError();
  const chunks = [];
  let length = 0;
  const reader = request.body?.getReader();
  if (reader) {
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        length += value.length;
        if (length > limit) { await reader.cancel(); throw new RangeError(); }
        chunks.push(value);
      }
    } finally { reader.releaseLock(); }
  }
  const bytes = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.length; }
  return bytes;
}

// Schema property order and defaults match Rust serde, including own_browser_profile=false
// for older workspaces and skipped empty folders.
function normalize(value, rule) {
  if (rule.$ref) return normalize(value, schema.$defs[rule.$ref.split("/").at(-1)]);
  if (rule.anyOf) {
    for (const alternative of rule.anyOf) {
      try { return normalize(value, alternative); } catch { /* Try the next declared type. */ }
    }
    throw new TypeError();
  }
  if ("const" in rule && value !== rule.const) throw new TypeError();
  if (rule.enum && !rule.enum.includes(value)) throw new TypeError();
  if (rule.type === "null") { if (value !== null) throw new TypeError(); return null; }
  if (rule.type === "string") {
    if (typeof value !== "string" || (rule.pattern && !new RegExp(rule.pattern).test(value))) throw new TypeError();
    // Reject unpaired surrogates, which cannot be represented by Rust strings.
    if (!value.isWellFormed()) throw new TypeError();
  }
  if (rule.type === "integer" && (!Number.isSafeInteger(value) || value < rule.minimum || value > rule.maximum)) throw new TypeError();
  if (rule.type === "boolean" && typeof value !== "boolean") throw new TypeError();
  if (rule.type === "array") {
    if (!Array.isArray(value)) throw new TypeError();
    return value.map(item => normalize(item, rule.items));
  }
  if (rule.type === "object") {
    if (value === null || typeof value !== "object" || Array.isArray(value)) throw new TypeError();
    const output = Object.create(null);
    for (const key of rule.required ?? []) if (!Object.hasOwn(value, key)) throw new TypeError();
    if (rule.properties) {
      for (const key of Object.keys(value)) if (!Object.hasOwn(rule.properties, key)) throw new TypeError();
      for (const [key, field] of Object.entries(rule.properties)) {
        if (!Object.hasOwn(value, key) && !Object.hasOwn(field, "default")) continue;
        const normalized = normalize(Object.hasOwn(value, key) ? value[key] : field.default, field);
        if (rule === schema.$defs.workspace && key === "folders" && normalized.length === 0) continue;
        if (rule === schema.$defs.workspace && key === "own_browser_profile_overridden" && normalized === false) continue;
        if (rule === schema.$defs.folder && key === "host" && normalized === null) continue;
        output[key] = normalized;
      }
    } else {
      for (const key of Object.keys(value).sort()) {
        if (rule.propertyNames) normalize(key, rule.propertyNames);
        output[key] = normalize(value[key], rule.additionalProperties);
      }
    }
    return output;
  }
  return value;
}

function validate(input) {
  const state = normalize(input, schema);
  for (const collection of collections) {
    for (const [key, entity] of Object.entries(state[collection])) {
      if (entity.id !== key || (entity.deleted_at_ms === null && entity.value === null)) throw new TypeError();
      const field = collection === "hosts" ? "label" : ["workspaces", "groups"].includes(collection) ? "id" : null;
      if (entity.value !== null && field && entity.value[field] !== key) throw new TypeError();
    }
  }
  for (const singleton of ["inbox_splits", "section_collapse"]) {
    const entity = state[singleton];
    if (entity !== null && (entity.id !== singleton || (entity.deleted_at_ms === null && entity.value === null))) throw new TypeError();
  }
  return state;
}

function compareBytes(a, b) {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i] - b[i];
  return a.length - b.length;
}
function winner(a, b) {
  if (!a) return b;
  if (!b) return a;
  const clockA = Math.max(a.updated_at_ms, a.deleted_at_ms ?? 0);
  const clockB = Math.max(b.updated_at_ms, b.deleted_at_ms ?? 0);
  if (clockA !== clockB) return clockA > clockB ? a : b;
  if ((a.deleted_at_ms !== null) !== (b.deleted_at_ms !== null)) return a.deleted_at_ms !== null ? a : b;
  return compareBytes(encoder.encode(JSON.stringify(a)), encoder.encode(JSON.stringify(b))) >= 0 ? a : b;
}

const live = entity => entity && entity.deleted_at_ms === null && entity.value !== null;
const canonicalOrder = (a, b) => compareBytes(encoder.encode(JSON.stringify(a)), encoder.encode(JSON.stringify(b)));
const assignment = meta => [meta.workspace_id, meta.workspace_source, meta.group_id];
const workspaceClock = entity => entity.value.workspace_updated_at_ms ?? entity.updated_at_ms;
function sessionConfig(meta) {
  const { workspace_id, workspace_source, workspace_updated_at_ms, group_id, last_used_ms, last_input_ms, frequent_visits_ms, ...config } = meta;
  return config;
}
// Same rules as merge_session_meta_entity in crates/multibot-core/src/sync_store.rs: settings are
// last-write-wins, the workspace assignment has its own clock, and activity only moves forward.
function mergeSession(a, b) {
  if (!live(a) || !live(b)) return winner(a, b);
  const config = (a.updated_at_ms - b.updated_at_ms || canonicalOrder(sessionConfig(a.value), sessionConfig(b.value))) >= 0 ? a : b;
  const assigned = (workspaceClock(a) - workspaceClock(b) || canonicalOrder(assignment(a.value), assignment(b.value))) >= 0 ? a : b;
  const value = { ...config.value };
  [value.workspace_id, value.workspace_source, value.group_id] = assignment(assigned.value);
  if (a.value.workspace_updated_at_ms !== undefined || b.value.workspace_updated_at_ms !== undefined) value.workspace_updated_at_ms = workspaceClock(assigned);
  const inputs = [a.value.last_input_ms, b.value.last_input_ms].filter(input => input !== null);
  value.last_input_ms = inputs.length ? Math.max(...inputs) : null;
  value.last_used_ms = Math.max(a.value.last_used_ms, b.value.last_used_ms);
  value.frequent_visits_ms = [...new Set([...a.value.frequent_visits_ms, ...b.value.frequent_visits_ms])].sort((x, y) => x - y).slice(-MAX_VISITS);
  return { ...config, value };
}
// Android copies fields it does not know, so its moves arrive with the previous move's clock, and
// it leaves the old section on the chat. Give such a move its own clock and drop a section that
// belongs to another workspace. The entity clock advances so the phone adopts the stamped copy.
function stampUnclockedMoves(current, incoming) {
  for (const [key, next] of Object.entries(incoming.session_meta)) {
    const previous = Object.hasOwn(current.session_meta, key) ? current.session_meta[key] : null;
    if (!live(previous) || !live(next) || next.updated_at_ms <= previous.updated_at_ms) continue;
    const before = previous.value, meta = next.value;
    if (meta.workspace_updated_at_ms !== before.workspace_updated_at_ms || canonicalOrder(assignment(before), assignment(meta)) === 0) continue;
    const groups = [incoming.groups, current.groups].find(groups => meta.group_id !== null && Object.hasOwn(groups, meta.group_id));
    const home = groups?.[meta.group_id].value?.workspace_id;
    const strayGroup = meta.workspace_id !== before.workspace_id && meta.group_id === before.group_id && home !== undefined && home !== (meta.workspace_id ?? "general");
    if (strayGroup) meta.group_id = null;
    if (!strayGroup && meta.workspace_updated_at_ms === undefined) continue;
    next.updated_at_ms = Math.min(next.updated_at_ms + 1, Number.MAX_SAFE_INTEGER);
    meta.workspace_updated_at_ms = next.updated_at_ms;
  }
}
export function merge(a, b) {
  const result = empty();
  for (const collection of collections) {
    result[collection] = Object.create(null);
    const local = a[collection] ?? {}, remote = b[collection] ?? {};
    const pick = collection === "session_meta" ? mergeSession : winner;
    for (const key of new Set([...Object.keys(local), ...Object.keys(remote)])) result[collection][key] = pick(Object.hasOwn(local, key) ? local[key] : null, Object.hasOwn(remote, key) ? remote[key] : null);
  }
  result.inbox_splits = winner(a.inbox_splits, b.inbox_splits) ?? null;
  result.section_collapse = winner(a.section_collapse, b.section_collapse) ?? null;
  result.favicon_hashes = Object.assign(Object.create(null), a.favicon_hashes);
  for (const [name, hash] of Object.entries(b.favicon_hashes)) result.favicon_hashes[name] = result.favicon_hashes[name] > hash ? result.favicon_hashes[name] : hash;
  return result;
}

function pngEnvelope(bytes) {
  if (bytes.length < 45 || ![137, 80, 78, 71, 13, 10, 26, 10].every((byte, i) => byte === bytes[i])) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint32(8) !== 13 || decoder.decode(bytes.subarray(12, 16)) !== "IHDR") return false;
  const width = view.getUint32(16), height = view.getUint32(20);
  return width > 0 && width <= 128 && width === height;
}

// Called only through the authenticated Worker binding, never exposed as a public route.
export class SidebarSync {
  constructor(ctx) { this.storage = ctx.storage; }

  async readSnapshot(storage) {
    const count = await storage.get("snapshot-count") ?? 0;
    if (!count) return empty();
    const chunks = await Promise.all(Array.from({ length: count }, (_, i) => storage.get(`snapshot:${i}`)));
    const length = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
    const bytes = new Uint8Array(length);
    let offset = 0;
    for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.length; }
    return validate(JSON.parse(decoder.decode(bytes)));
  }

  async fetch(request) {
    try {
      const path = new URL(request.url).pathname;
      if (path === "/v1/multibot/sync") {
        if (request.method === "GET") return json(await this.storage.transaction(storage => this.readSnapshot(storage)));
        if (request.method !== "PUT") return json({ error: "method" }, 405);
        const incoming = validate(JSON.parse(decoder.decode(await boundedBody(request, MAX_SNAPSHOT))));
        const merged = await this.storage.transaction(async storage => {
          const current = await this.readSnapshot(storage);
          stampUnclockedMoves(current, incoming);
          const merged = merge(current, incoming);
          // Never publish a manifest that references blobs the account has not uploaded.
          for (const hash of new Set(Object.values(merged.favicon_hashes))) if (!await storage.get(`favicon:${hash}`)) throw new TypeError();
          const bytes = encoder.encode(JSON.stringify(merged));
          if (bytes.length > MAX_SNAPSHOT) throw new RangeError();
          const oldCount = await storage.get("snapshot-count") ?? 0;
          const count = Math.ceil(bytes.length / MAX_ICON);
          const writes = { "snapshot-count": count };
          for (let i = 0; i < count; i++) writes[`snapshot:${i}`] = bytes.slice(i * MAX_ICON, (i + 1) * MAX_ICON);
          await storage.put(writes);
          for (let i = count; i < oldCount; i++) await storage.delete(`snapshot:${i}`);
          return merged;
        });
        return json(merged);
      }
      const match = /^\/v1\/multibot\/favicons\/([0-9a-f]{64})$/.exec(path);
      if (!match) return json({ error: "not_found" }, 404);
      const key = `favicon:${match[1]}`;
      if (request.method === "GET") {
        const bytes = await this.storage.get(key);
        return bytes ? new Response(bytes, { headers: { "Content-Type": "image/png", "Cache-Control": "private, max-age=31536000, immutable" } }) : json({ error: "not_found" }, 404);
      }
      if (request.method !== "PUT") return json({ error: "method" }, 405);
      const bytes = await boundedBody(request, MAX_ICON);
      const hash = [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(byte => byte.toString(16).padStart(2, "0")).join("");
      if (hash !== match[1] || !pngEnvelope(bytes)) return json({ error: "invalid_icon" }, 400);
      await this.storage.put(key, bytes);
      return new Response(null, { status: 204 });
    } catch (error) {
      if (error instanceof RangeError) return json({ error: "too_large" }, 413);
      if (error instanceof TypeError || error instanceof SyntaxError) return json({ error: "invalid_payload" }, 400);
      return json({ error: "unavailable" }, 503);
    }
  }
}

export default {
  async fetch(request, env) {
    const path = new URL(request.url).pathname;
    if (path !== "/v1/multibot/sync" && !/^\/v1\/multibot\/favicons\/[0-9a-f]{64}$/.test(path)) return json({ error: "not_found" }, 404);
    const authorization = request.headers.get("Authorization");
    if (!authorization?.startsWith("Bearer ")) return json({ error: "unauthorized" }, 401);
    try {
      // AUTH must validate the token, issuer/audience/expiry and return the stable account ID.
      const authPath = typeof env.AUTH_PATH === "string" && env.AUTH_PATH.startsWith("/") ? env.AUTH_PATH : "/oauth/userinfo";
      const identity = await env.AUTH.fetch(`https://account.internal${authPath}`, { headers: { Authorization: authorization }, redirect: "manual" });
      if (identity.status === 401 || identity.status === 403) return json({ error: "unauthorized" }, 401);
      if (!identity.ok) return json({ error: "unavailable" }, 503);
      const parsed = JSON.parse(decoder.decode(await boundedBody(identity, 64 * 1024)));
      let sub;
      if (authPath === "/v1/me") {
        if (typeof parsed?.device_id !== "string" || !parsed.device_id.length) return json({ error: "device_required" }, 403);
        sub = parsed.account;
      } else {
        sub = parsed?.sub;
      }
      if (typeof sub !== "string" || !sub.length || sub.length > 1024) return json({ error: "unavailable" }, 503);
      return await env.SYNC.get(env.SYNC.idFromName(sub)).fetch(request);
    } catch { return json({ error: "unavailable" }, 503); }
  },
};
