#!/usr/bin/env python3
"""Drive the release daemon in a disposable HOME; retain proof outside it."""
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[4]
binary = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")) / "release/multibotd"
binary = binary.resolve(strict=True)
evidence = Path(sys.argv[1]).resolve()
evidence.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(prefix="mb-verify-") as scratch, (evidence / "daemon.jsonl").open("w") as log:
    home = Path(scratch)
    env = dict(os.environ, HOME=scratch, XDG_CONFIG_HOME=str(home / ".config"),
               XDG_DATA_HOME=str(home / ".local/share"), XDG_STATE_HOME=str(home / ".local/state"),
               XDG_CACHE_HOME=str(home / ".cache"), CLAUDE_CONFIG_DIR=str(home / ".claude"),
               CODEX_HOME=str(home / ".codex"))
    fixture = home / ".claude/projects/-tmp-proj-basic/verify-session.jsonl"
    fixture.parent.mkdir(parents=True)
    shutil.copyfile(root / "e2e/fixtures/claude/basic_slice1.jsonl", fixture)
    version = subprocess.check_output([str(binary), "--version"], env=env, text=True).strip()
    assert re.fullmatch(r"multibotd \d+\.\d+\.\d+.*", version), version
    log.write(json.dumps({"binary": str(binary), "version": version,
                          "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}) + "\n")
    with (evidence / "daemon.stderr").open("w") as stderr:
        proc = subprocess.Popen([str(binary), "--stdio"], env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=stderr, text=True)
        selector = selectors.DefaultSelector()
        selector.register(proc.stdout, selectors.EVENT_READ)
        def exchange(request, event):
            log.write(json.dumps({"request": request}) + "\n")
            log.flush()
            proc.stdin.write(json.dumps(request) + "\n")
            proc.stdin.flush()
            assert selector.select(15), f"timeout waiting for {event}"
            line = proc.stdout.readline()
            log.write(line)
            log.flush()
            response = json.loads(line)
            assert response.get("event") == event, response
            return response
        try:
            ack = exchange({"op": "hello", "client_version": "0.1.0"}, "hello_ack")
            assert ack["protocol_version"] == 1 and ack["pid"] == proc.pid, ack
            assert re.fullmatch(r"[0-9a-f]{12}", ack["binary_hash"]), ack
            assert ack["binary_hash"] == hashlib.sha256(binary.read_bytes()).hexdigest()[:12]
            assert exchange({"op": "ping", "nonce": 152}, "pong")["nonce"] == 152
            sessions = exchange({"op": "list_sessions", "limit": 50}, "sessions")
            assert isinstance(sessions["sessions"], list)
            archived = exchange({"op": "list_sessions", "limit": 50, "include_archived": True}, "sessions")
            assert any(s["id"] == "verify-session" for s in archived["sessions"]), archived
            payload = {"kind": "verification", "version": version}
            report = exchange({"op": "report_crash", "report_id": "verify-152",
                               "payload_json": json.dumps(payload)}, "crash_recorded")
            assert report["report_id"] == "verify-152"
            stored = json.loads((home / ".multibot/crashes/verify-152.json").read_text())
            assert stored == payload
            (evidence / "crash.json").write_text(json.dumps(stored) + "\n")
            status = Path(f"/proc/{proc.pid}/status").read_text()
            (evidence / "daemon-status.txt").write_text(status)
            peak_kib = int(re.search(r"^VmHWM:\s+(\d+)", status, re.M)[1])
            assert peak_kib * 1024 < 10_000_000, f"RSS peak {peak_kib} KiB >= 10 MB"
            proc.stdin.close()
            assert proc.wait(timeout=15) == 0
            print(f"PASS: hello, ping, session discovery, crash persistence; peak RSS {peak_kib} KiB")
        finally:
            selector.close()
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
assert (evidence / "daemon.jsonl").is_file()
print(f"Evidence retained: {evidence}")
