# Multibot account sync v1

Sync shares the server catalog, sidebar organization and custom PNG icons between
Multibot desktop and Android. It does not share SSH authentication or chat history.
MBRU-251 uses the entity format shipped in MBRU-249. MBRU-337 adds fixed-section
collapse and per-session read, Waiting and Done/Inbox-exclusion state.

## Origins and authentication

The desktop uses `AccountClient`'s configured origin, normally
`https://account.multiprompt.dev` (`DEFAULT_ACCOUNT_ORIGIN`). Set
`MULTIBOT_SYNC_ORIGIN=https://your-sync-origin.example` to move **only** the four
sync endpoints. OAuth and Deepgram requests still use the account origin. Only
HTTPS origins are accepted, except `http://127.0.0.1:PORT` for mock HTTP tests.
Redirects are disabled so bearer tokens cannot follow them to another origin.
The override must be a service trusted with the same account access token.

Every request requires `Authorization: Bearer ACCESS_TOKEN`. The service must
validate the token and derive a stable account ID from it; never accept a user ID
from the URL, JSON, email, or caller-supplied identity header. Refresh an expired
token through the existing account OAuth flow, retry a rejected access token once,
and keep refresh tokens strictly device-local.

## Endpoints

| Method and path | Request | Success |
|---|---|---|
| `GET /v1/multibot/sync` | No body | `200`, current snapshot; a new account receives the empty snapshot below |
| `PUT /v1/multibot/sync` | Snapshot JSON, at most 4 MiB UTF-8 | `200`, the **atomically merged** complete snapshot, including simultaneous edits |
| `GET /v1/multibot/favicons/{sha256}` | No body | `200 image/png`, exact bytes; `404` only if that blob is absent |
| `PUT /v1/multibot/favicons/{sha256}` | `image/png`, at most 65,536 bytes | `204`; repeating the same upload is safe |

Snapshots use `Content-Type: application/json`. Snapshot `404` means the endpoint
is not deployed, **not** an empty remote catalog. Authentication errors use
`401`/`403`; invalid JSON/schema/hash/image uses `400`; oversized input uses `413`;
service/storage outages use `503`. Never include tokens or request bodies in error
messages or logs. Reads return `Cache-Control: no-store`; blobs may use private,
immutable caching. Do not enable public caches for account blobs.

## JSON contract

The machine-readable contract is [sync-schema.json](sync-schema.json). Rust's
`SyncedSidebarState`, `SyncEntity`, and `SyncedHost` in
`crates/multibot-core/src/sync_store.rs` define the desktop representation.
Optional fields default as specified in the schema. Unknown fields are rejected
by the Worker, including nested credential/history fields. IDs are opaque strings,
not array indexes. Numbers must be nonnegative JSON safe integers, timestamps in
Unix milliseconds. Clients must preserve all unknown-to-their-UI entities and
all tombstones; do not rebuild a snapshot from only currently displayed rows.

Empty account:

```json
{"schema_version":1,"hosts":{},"workspaces":{},"groups":{},"session_meta":{},"favorites":{},"inbox_splits":null,"section_collapse":null,"unread_boundaries":{},"waiting_sessions":{},"inbox_excluded":{},"favicon_hashes":{}}
```

Each map entry is an entity:

```json
{"id":"vps","updated_at_ms":1730000000000,"deleted_at_ms":null,"value":{"label":"vps","hostname":"host.example","user":"dev","port":22,"auto_deploy":true}}
```

Deletion retains its ID and clock:

```json
{"id":"vps","updated_at_ms":1730000000000,"deleted_at_ms":1730000000100,"value":null}
```

| Field | Key and value |
|---|---|
| `hosts` | Server label → connection metadata (`label`, `hostname`, `user`, `port`, `auto_deploy`). New devices supply their own authentication. Changing host/user/port clears the local key association. |
| `workspaces` | Workspace ID → name, folders (`host`/`path`), favicon basename, color, archived/snoozed state, position, last active session key. |
| `groups` | Group ID → name, color, collapsed state, workspace ID, position. |
| `session_meta` | Canonical `host:agent:session` key → workspace/group assignments, ordinary/starred pins and ordering, favicon, face/color, mute/reminder/lifecycle and activity metadata. `hibernate_reply_boundary` contains only IDs/clocks, never reply text. |
| `favorites` | Canonical session key → `true`; removing a favorite produces a tombstone. |
| `inbox_splits` | Optional singleton entity with ID `inbox_splits`, value containing `frequent`, `favorites`, `all`, `frequent_first` booleans, plus optional `general` (boolean, omitted while true) and `split_order` (array of view and workspace IDs, omitted while empty). |
| `section_collapse` | Optional singleton entity with ID `section_collapse`, value containing `pinned`, `recents`, `rooms` booleans (default `false`). A tombstone resets all three to expanded. |
| `unread_boundaries` | Canonical session key → `last_read_assistant_id` (nullable message ID), `last_read_ms` (default `0`), `manual_unread` (nullable boolean). No message text. |
| `waiting_sessions` | Canonical session key → `archived_at_ms`, `last_activity_ms` (default `0`), `last_assistant_id` (nullable message ID), `was_unread`, `quiet_at_archive`, `approval_at_archive` (booleans defaulting to `false`). Removing Waiting produces a tombstone. |
| `inbox_excluded` | Canonical session key → `true` for Done/Inbox exclusion. Removing exclusion produces a tombstone; a live `false` also clears exclusion. |
| `favicon_hashes` | Safe cache basename → full lowercase 64-digit SHA-256 of exact PNG bytes. This is a grow-only manifest, not icon data. Entity favicon fields select the current icon; clearing/replacing them is clocked on that entity. |

The four MBRU-337 fields are optional additions to schema v1. Older snapshots
normalize missing `section_collapse` to `null` and the three maps to `{}`; omissions
never clear server or local state. New clients accept old snapshots without these
fields. Older clients must tolerate these additions to read an expanded snapshot.
The read/Waiting payloads reject unknown fields and contain only IDs, timestamps
and booleans. Recent-view history and the local Waiting undo stack remain local.

**Never serialize settings or WorkspaceStore wholesale.** Export only the explicit
snapshot fields above. `identity_file` (even its path), private/public SSH key
material, passphrases, account tokens, Deepgram keys, chat messages/transcripts,
local session-title/history caches, reactions, and outboxes do not belong in this
API. The existing Deepgram-secret API is separate and unchanged. User-entered
workspace names/reminder notes are metadata, not automatically copied chat text.

## Merge rules (also required on Android and the service)

1. Merge every ID independently. Missing map keys are not deletions.
2. Compare `max(updated_at_ms, deleted_at_ms ?? 0)`; the greater clock wins.
3. At equal clocks, a tombstone beats a live value.
4. Remaining ties choose the greater UTF-8 byte sequence of compact Rust-serde
   entity JSON. Entity field order is `id, updated_at_ms, deleted_at_ms, value`;
   nested field order/defaults follow the schema's `properties` order. Omit empty
   workspace `folders` and null folder `host`. Do not alphabetically sort struct
   fields or compare UTF-16 strings. The Worker normalizes defaults before merging.
5. Apply the same rules to `inbox_splits` and `section_collapse`. Merge manifest
   keys by lexical maximum hash (basenames are immutable content addresses).
6. Export changes against the last snapshot **applied on this device**. Preserve
   clocks for unchanged entities. Clock an edit/delete at
   `max(wall_clock_ms, previous_effective_clock + 1)`. Keep tombstones indefinitely;
   deletion garbage collection requires a future acknowledgement protocol.

A PUT is a merge, never a replacement. A service implemented as GET → ordinary KV
PUT can lose concurrent device edits and is not conforming. The reference Worker
uses one Durable Object per authenticated account and a storage transaction.

## Client lifecycle and failure handling

Desktop starts one shared, nonblocking background worker on startup with a saved
account, or after sign-in. Shared-store changes clock metadata immediately and
coalesce behind a 750 ms quiet period. Network, hashing, image decoding and icon
file reads run off the UI thread. The worker pulls every 60 seconds while signed
in, including after failures, without repainting unchanged UI. Account operations
share a lock so refresh-token rotation cannot race Deepgram synchronization.

Before network I/O, persist pending clocks/tombstones in Multibot's own
`sidebar-sync.json`. Pull and validate; merge with local state; upload missing local
icons; download missing remote icons; PUT if the merged state differs. Verify every
download's hash, PNG decoder result, size (≤64 KiB), and square dimensions
(1–128 px) **before** caching. Never normalize downloaded bytes: that would change
their content address. Manifest names must be safe basenames without `..`, slashes,
backslashes, or colons. Local non-regular icon entries are not followed or replaced.
Only explicit custom sidebar icons are newly added to account sync, not the daemon's
repository-icon cache.

Apply a successful response onto the latest in-memory snapshot, not the snapshot
sent over HTTP. This preserves edits made during a request. Save the merged
workspace/settings state and journal; preserve local-only fields and unchanged
endpoint key associations. Acknowledgements do not create new entity clocks.
Sign-out clears tokens, stops scheduling and rejects old in-flight results, but
keeps the local sidebar. Switching accounts intentionally makes the current
Multibot profile's local sidebar available to the newly signed-in account.

On connection failures, `404`, `5xx`, corrupt responses or unavailable blobs, keep
the current sidebar and pending edits; retry without discarding local data. A
corrupt local journal pauses sync rather than inventing an empty baseline. There
are no writes to ZigShell or the legacy multiprompt repository. This journal is
not a second copy of chat history.

## Standalone Cloudflare Worker

[sync-worker.mjs](sync-worker.mjs) plus `sync-schema.json` is the reference module
Worker. No deployment, paid resource, key, or existing account service is changed
by this PR. Bundle it with Wrangler and configure:

```toml
name = "multibot-sync"
main = "docs/sync-worker.mjs"
compatibility_date = "2026-01-01"

[[services]]
binding = "AUTH"
service = "your-existing-account-service"

[[durable_objects.bindings]]
name = "SYNC"
class_name = "SidebarSync"

[[migrations]]
tag = "v1"
new_sqlite_classes = ["SidebarSync"]
```

[wrangler.sync.jsonc](wrangler.sync.jsonc) is the checked-in config: `multibot-sync` on
`account.multiprompt.dev/v1/multibot/*`, bound to the `multiprompt-account`
service as `AUTH` and to the `SidebarSync` Durable Object as `SYNC`. It sets
`AUTH_PATH=/v1/me`; no account ID, key or secret lives in the file.

The sole integration seam is `AUTH.fetch` in the exported handler, forwarding the
bearer token to the internal path named by the `AUTH_PATH` var. With the default
`/oauth/userinfo` it needs `200 {"sub":"stable-id"}`. With `/v1/me` it needs
`200 {"account":"stable-id","device_id":"..."}`; a token with no `device_id`
(browser session or service key) gets `403 device_required`, so only a signed-in
device reads or writes a sidebar. That account service must validate token issuer,
audience, expiry and signature (or opaque-token session). Adapt that internal path
to the deployed account service if needed; never replace it with unverified JWT
decoding. Auth failures become `401`, auth outages `503`.
No AUTH binding or no valid stable subject fails closed. The Durable Object class
must not have a separate public route. Add account-service rate limits and approved
storage quotas before production provisioning.

Snapshots are chunked into 64 KiB storage values, under Durable Object per-value
limits; updates are transactional. Blobs are account-scoped and hash checked.
The Worker checks the PNG envelope/dimensions; clients additionally decode the
PNG before caching. The service retains old blobs and tombstones. There is no
live-data deletion endpoint. Optional browser CORS must allow only approved app
origins; native desktop/Android clients do not require CORS.

## Verification

GitHub-hosted CI runs Rust mock-HTTP tests in core and desktop, and Node tests for
the standalone Worker. They cover device-to-device sidebar/icon round trips,
concurrent offline edits and stale PUTs, tombstones/restarts, in-flight desktop
edits, credential/transcript exclusion, account isolation, invalid hashes and
bounded bodies, and `404`/`503`/closed-listener recovery. No local Rust build/test
or local full suite is required or allowed on the shared VPS. Mock HTTP proof is
not proof of a deployed account endpoint or an Android implementation.
