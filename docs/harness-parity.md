# Harness parity contract

MBRU-180 audits Antigravity, Pi, Claude Code and Codex against the Antigravity
experience. This branch adds verification only. It does not fix production bugs.

## Tier A — PR gate

`./scripts/verify.sh` runs the active Rust contracts and the probe's hermetic
negative controls. No live CLI or LLM is invoked by these new checks.

- `scripts/harness-parity-contract.json` registers 28 feature cells, all 16
  directed harness/model transitions, and four three-harness chains.
- `crates/multibotd/src/process/tests/parity_matrix.rs` drives daemon behavior
  with disposable transcript fixtures and fake executable boundaries.
- `crates/multibot-desktop/src/chat_view_tests/parity_matrix.rs` drives the
  headless composer, attachments and switch state.
- Known failures retain their assertions under `#[ignore = "BUG: ..."]`.
  Passing subcontracts stay active even when another part of their cell fails.
- Two contracts are intentionally shipped as product behaviour, not bugs:
  a busy Antigravity host with a live stdin takes frames immediately, and an
  interrupted chat accepts a Force-Send ahead of its backlog while a plain steer
  appends to the back. Both run actively.
- The registry checks cardinality, uniqueness and test declarations. Negative
  controls remove and duplicate each contract type and invent a missing test.

Run with two test threads. Compilation is separate from the nextest execution
summary used for the incremental runtime budget.

```sh
export PATH="$HOME/.cargo/bin:$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 NEXTEST_TEST_THREADS=2
NEXTEST_PROFILE=parity cargo nextest run -p multibotd -p multibot-desktop \
  -E 'test(parity_)' --test-threads 2
NEXTEST_PROFILE=parity-bugs cargo nextest run -p multibotd -p multibot-desktop \
  --run-ignored only -E 'test(parity_)' --test-threads 2
```

The second command must fail while bugs remain. Nextest's fail-fast setting is
disabled so it records every reproducer, not just the first failure. These two
profiles retain JUnit results in `target/nextest/{parity,parity-bugs}/junit.xml`.
Do not change sources between the runs and the scorecard. Retain both XML files
with the report when moving evidence off this worktree.

## Tier B — installed binaries

```sh
./scripts/harness-parity-probe.py --multibotd ./target/release/multibotd \
  --out-dir /tmp/harness-parity-report
./scripts/harness-parity-probe.py --cli-only --out-dir /tmp/harness-parity-cli
```

The runner uses Python's standard library. Each daemon lane gets its own
`/tmp/multibot-parity-home-*` HOME, empty git repository and non-git directory.
Only the documented auth/config allowlist is read from the source HOME. Copies
are private regular files, never session/history directory copies or symlinks.
Executable integrations in copied settings are disabled and absolute HOME
references are rebased. New skill and attachment fixtures belong to the probe.
Children run in owned process groups and are terminated before HOME cleanup.
A 540-second internal budget leaves teardown time under the 600-second wrapper.

Phase 1 records real binary paths, hashes, versions, help contracts and Pi's
model listing without sending prompts. Phase 2 drives `multibotd --stdio` using
its actual newline-delimited JSON protocol. The history request is
`read_history`, not `get_history` or JSON-RPC. Direct CLI diagnostics retain
exit codes and sanitized stderr when the daemon discards them. Pi's empty
prepaid default is retried with the first ready authenticated provider
(`pi auth check`, tried in openai, openai-codex, anthropic, vercel-ai-gateway
order): `openai/gpt-5.4` drives fallback spawns and cross-harness targets, and
`openai/gpt-5.4-mini` proves mid-session model switches. The runner never logs
in, rotates credentials or copies refreshed authentication back to the real HOME.

Artifacts:

- `scorecard.json` and `scorecard.md`: each registered contract and its evidence.
- `cli-ground-truth.json`: binary identity, help and version observations.
- `live-observations.json`: sanitized requests, replies and direct diagnostics,
  plus cleanup confirmation for each HOME.

A cell is PASS only when every required observation passes. A concrete failure
makes it BUG, even if unrelated observations are unavailable. UPSTREAM_CEILING
requires real binary evidence of a capability limit. Account quotas, expired
credentials, timeouts and missing test results cannot establish that ceiling.
They remain explicit missing evidence (`status: null`, `verification:
INCONCLUSIVE`) and make the full runner exit 2. A switch or chain is additionally
INCONCLUSIVE when the source harness never produced a verified first reply: a
switch that started from a blocked host proves nothing about the switch itself.
`--cli-only` exits 0 after recording ground truth; it does not claim live
conformance.

This deliberate incomplete state is preferable to inventing one of the three
conformance verdicts when the required observation could not be made.

## Boundaries of proof

Headless desktop tests do not measure physical Windows GPU usage. No new test
changes adapter policy, keyboard mappings, legacy storage, daemon rendering or
RSS limits. The existing verification gate remains responsible for those
contracts. A scorecard is an audit result, not permission to alter production
logic on this branch.
