#!/usr/bin/env python3
"""Real-binary harness conformance. Never reads or modifies real session directories.

Tier A evidence is read from target/nextest/{parity,parity-bugs}/junit.xml.
Unobserved contracts remain INCONCLUSIVE (null status), never a fabricated pass
or upstream ceiling. --cli-only is strictly help/version/model discovery.
"""
import argparse
import base64
import concurrent.futures
import contextlib
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import xml.etree.ElementTree as ET
import zlib

AGENTS = {"antigravity": "agy", "pi": "pi", "claude": "claude", "codex": "codex"}
AUTH_FILES = (
    ".codex/auth.json", ".codex/config.toml", ".claude/.credentials.json", ".claude.json",
    ".pi/agent/auth.json", ".pi/agent/models.json", ".pi/agent/settings.json",
    ".gemini/jetski-standalone-oauth-token", ".gemini/settings.json",
    ".gemini/antigravity-cli/antigravity-oauth-token", ".gemini/antigravity-cli/installation_id",
)
UNSET = ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR",
         "PI_CODING_AGENT_SESSION_DIR", "MULTIBOT_SESSION_ID")
# 1x1 truecolor PNG: valid signature, IHDR, zlib-compressed IDAT and IEND with real CRCs.
# `--self-test` re-parses this so a truncated fixture cannot silently pass the image check.
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mMQVDIGAACuAGcr43LzAAAAAElFTkSuQmCC")
REPO = Path(__file__).resolve().parent.parent
STOP = threading.Event()
DEADLINE = float("inf")


def check_deadline():
    if STOP.is_set() or time.monotonic() >= DEADLINE:
        raise RuntimeError("probe run cancelled or reached its 540s budget")


class Sanitizer:
    def __init__(self):
        self.secrets = set()
        self.lock = threading.Lock()
        for key, value in os.environ.items():
            if re.search(r"TOKEN|SECRET|PASSWORD|API_KEY|JWT", key, re.I) and len(value) >= 6:
                with self.lock:
                    self.secrets.add(value)

    def learn(self, raw):
        try:
            data = json.loads(raw)
        except (ValueError, UnicodeError):
            # OAuth files can be a bare token rather than JSON.
            if len(raw.strip()) > 20 and not any(c.isspace() for c in raw.strip()):
                with self.lock:
                    self.secrets.add(raw.strip())
            return
        def visit(value, sensitive=False):
            if isinstance(value, dict):
                for key, item in value.items():
                    visit(item, sensitive or bool(re.search(r"token|secret|password|api.?key|credential", key, re.I)))
            elif isinstance(value, list):
                for item in value:
                    visit(item, sensitive)
            elif sensitive and isinstance(value, str) and len(value) >= 6:
                with self.lock:
                    self.secrets.add(value)
        visit(data)

    def text(self, value):
        text = str(value)
        with self.lock:
            secrets = sorted(self.secrets, key=len, reverse=True)
        for secret in secrets:
            text = text.replace(secret, "[REDACTED]")
        text = re.sub(r"(?i)(Bearer\s+)[\w.~/+\-=]+", r"\1[REDACTED]", text)
        text = re.sub(r"\b(?:sk-|ghp_|gho_|xox[baprs]-)[A-Za-z0-9_\-]+", "[REDACTED]", text)
        text = re.sub(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", "[REDACTED]", text)
        text = re.sub(r'(?i)((?:access_token|refresh_token|api_key|authorization)[\"\s:=]+)[^\s,\"}]+', r'\1[REDACTED]', text)
        return text

    def obj(self, value):
        if isinstance(value, dict):
            return {key: ("[REDACTED]" if re.search(r"^(?:access_?token|refresh_?token|api_?key|authorization|credentials?)$", key, re.I) else self.obj(item)) for key, item in value.items()}
        if isinstance(value, list):
            return [self.obj(item) for item in value]
        return self.text(value) if isinstance(value, str) else value


def kill_group(proc):
    with contextlib.suppress(ProcessLookupError):
        os.killpg(proc.pid, signal.SIGTERM)
    try:
        proc.wait(timeout=2)
    except subprocess.TimeoutExpired:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=2)
    # The group can outlive its leader (persistent agy and children).
    with contextlib.suppress(ProcessLookupError):
        os.killpg(proc.pid, signal.SIGKILL)


def run_command(argv, env, cwd, timeout=15, input_text=None):
    check_deadline()
    start = time.monotonic()
    timeout = max(0.1, min(timeout, DEADLINE - start))
    proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, start_new_session=True)
    timed_out = False
    try:
        stdout, stderr = proc.communicate(input_text, timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group(proc)
        stdout, stderr = proc.communicate()
    finally:
        kill_group(proc)
    return {"command": argv, "exit_code": proc.returncode, "timeout": timed_out,
            "elapsed_s": round(time.monotonic() - start, 3),
            "stdout": stdout[:24000], "stderr": stderr[:6000]}


class Isolation:
    def __init__(self, source_home, sanitizer):
        self.source_home = source_home
        self.sanitizer = sanitizer
        self.home = Path(tempfile.mkdtemp(prefix="multibot-parity-home-"))
        self.closed = False
        self.env = os.environ.copy()
        for key in UNSET:
            self.env.pop(key, None)
        for key in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME",
                    "GIT_DIR", "GIT_WORK_TREE", "GIT_CONFIG", "GIT_CONFIG_GLOBAL",
                    "GIT_CONFIG_SYSTEM", "TMUX", "SSH_AUTH_SOCK", "NODE_OPTIONS"):
            self.env.pop(key, None)
        self.env.update(HOME=str(self.home), XDG_CONFIG_HOME=str(self.home / ".config"),
                        XDG_CACHE_HOME=str(self.home / ".cache"),
                        XDG_DATA_HOME=str(self.home / ".local/share"),
                        XDG_STATE_HOME=str(self.home / ".local/state"),
                        GIT_CONFIG_NOSYSTEM="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                        NO_COLOR="1", CI="1")
        paths = [source_home / p for p in (".local/bin", ".npm-global/bin", ".bun/bin", ".claude/local")]
        self.env["PATH"] = os.pathsep.join(map(str, paths)) + os.pathsep + os.environ.get("PATH", "")
        self.git = self.home / "git-cwd"
        self.nongit = self.home / "non-git-cwd"

    def __enter__(self):
        try:
            check_deadline()
            for relative in AUTH_FILES:
                source = self.source_home / relative
                if not source.is_file():
                    continue
                raw = source.read_text()
                self.sanitizer.learn(raw)
                dest = self.home / relative
                dest.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                # Rebase absolute references away from the real user's home.
                dest.write_text(raw.replace(str(self.source_home), str(self.home)))
                dest.chmod(0o600)
            # Copied settings must not launch the owner's hooks, extensions or MCPs.
            for relative in (".claude.json", ".gemini/settings.json", ".pi/agent/settings.json"):
                path = self.home / relative
                if path.exists():
                    try:
                        data = json.loads(path.read_text())
                        for key in ("projects", "hooks", "mcpServers", "extensions", "packages", "enabledPlugins"):
                            data.pop(key, None)
                        if relative.startswith(".pi"):
                            data.update(packages=[], extensions=[])
                        path.write_text(json.dumps(data))
                        path.chmod(0o600)
                    except ValueError:
                        # Do not run a CLI with an uninspectable executable config.
                        raise RuntimeError(f"invalid isolated config: {relative}") from None
            claude_settings = self.home / ".claude/settings.json"
            claude_settings.parent.mkdir(exist_ok=True)
            claude_settings.write_text(json.dumps({"disableAllHooks": True, "enableAllProjectMcpServers": False}))
            claude_settings.chmod(0o600)
            config = self.home / ".codex/config.toml"
            if config.exists():
                # Retain model/provider configuration, not executable integrations.
                lines, keep = [], True
                for line in config.read_text().splitlines():
                    if line.lstrip().startswith("["):
                        keep = not bool(re.search(r"mcp_servers|plugins|projects|hooks|agents", line))
                    if keep and not re.match(r"\s*(notify|cli_auth_credentials_store)\s*=", line):
                        lines.append(line)
                config.write_text("\n".join(lines) + "\n")
                config.chmod(0o600)
            for relative in (".agents/skills/parity-probe", ".claude/skills/parity-probe", ".pi/agent/skills/parity-probe"):
                skill = self.home / relative
                skill.mkdir(parents=True, exist_ok=True)
                (skill / "SKILL.md").write_text("---\nname: parity-probe\ndescription: Disposable contract fixture\n---\nReply PARITY_SKILL_42\n")
            self.git.mkdir()
            self.nongit.mkdir()
            for argv in (["git", "init", "-q", str(self.git)],
                         ["git", "-c", "user.name=Parity Probe", "-c", "user.email=parity@users.noreply.github.com",
                          "commit", "--allow-empty", "-qm", "probe fixture"]):
                result = run_command(argv, self.env, self.git)
                if result["exit_code"]:
                    raise RuntimeError("isolated git fixture setup failed")
            return self
        except BaseException:
            self.close()
            raise

    def close(self):
        shutil.rmtree(self.home)
        self.closed = not self.home.exists()

    def __exit__(self, *args):
        self.close()


class Daemon:
    def __init__(self, binary, isolation, sanitizer):
        self.iso = isolation
        self.sanitizer = sanitizer
        self.events = []
        self.requests = []
        self.stderr = []
        self.peak_rss_bytes = 0
        self.inbox = queue.Queue()
        self.proc = subprocess.Popen([str(binary), "--stdio"], env=isolation.env, cwd=isolation.git,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                     text=True, bufsize=1, start_new_session=True)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.err_reader = threading.Thread(target=self._read_err, daemon=True)
        self.reader.start()
        self.err_reader.start()

    def _read(self):
        for line in self.proc.stdout:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            event = self.sanitizer.obj(event)
            self.events.append(event)
            self.inbox.put(event)
        self.inbox.put({"event": "daemon_eof", "exit_code": self.proc.poll()})

    def _read_err(self):
        for line in self.proc.stderr:
            self.stderr.append(self.sanitizer.text(line)[:2000])

    def send(self, op, **fields):
        check_deadline()
        with contextlib.suppress(OSError):
            status = Path(f"/proc/{self.proc.pid}/status").read_text()
            peak = re.search(r"^VmHWM:\s+(\d+) kB", status, re.M)
            if peak:
                self.peak_rss_bytes = max(self.peak_rss_bytes, int(peak[1]) * 1024)
        request = {"op": op, **fields}
        self.requests.append(self.sanitizer.obj(request))
        self.proc.stdin.write(json.dumps(request) + "\n")
        self.proc.stdin.flush()

    def wait(self, predicate, timeout=55):
        deadline = min(time.monotonic() + timeout, DEADLINE)
        while time.monotonic() < deadline:
            check_deadline()
            try:
                event = self.inbox.get(timeout=max(0.001, deadline - time.monotonic()))
            except queue.Empty:
                break
            if predicate(event):
                return event
            if event["event"] in ("error", "daemon_eof"):
                return event
        return {"event": "probe_timeout", "timeout_s": timeout}

    def history(self, session, **fields):
        self.send("read_history", session_id=session["id"], source_path=session["source_path"], agent=session["agent"], **fields)
        return self.wait(lambda e: e["event"] == "history" and e["session_id"] == session["id"], timeout=5)

    def turn(self, session, text, options=None, timeout=55):
        before = self.history(session)
        offset = len(self.events)
        # Discard stale working events from an earlier turn before sending a new one.
        while not self.inbox.empty():
            self.inbox.get_nowait()
        self.send("send_prompt", session_id=session["id"], agent=session["agent"], cwd=session["cwd"], text=text, options=options)
        deadline = time.monotonic() + timeout
        early_idle = []
        while True:
            done = self.wait(lambda e: e["event"] == "history_append" and e["session_id"] == session["id"] and e.get("working") is False,
                             max(0.001, deadline - time.monotonic()))
            history = self.history(session)
            reply = new_reply(before, history)
            if reply or done["event"] != "history_append" or time.monotonic() >= deadline:
                break
            early_idle.append(done)
        return {"completion": done, "early_idle_events": early_idle, "history": history,
                "reply": reply, "events": self.events[offset:]}

    def spawn(self, agent, prompt, cwd=None, options=None):
        offset = len(self.events)
        self.send("spawn_session", agent=agent, cwd=str(cwd or self.iso.git), title="Parity probe", initial_prompt=prompt, options=options)
        ack = self.wait(lambda e: e["event"] == "session_spawned", timeout=8)
        if ack["event"] != "session_spawned":
            return None, {"ack": ack}
        session = ack["session"]
        self.send("watch_session", session_id=session["id"], source_path=session["source_path"], agent=agent)
        if prompt:
            # Completion may arrive before SessionSpawned. Inspect captured events first.
            completed = any(e.get("session_id") == session["id"] and e.get("working") is False for e in self.events[offset:])
            if not completed:
                self.wait(lambda e: e["event"] == "history_append" and e["session_id"] == session["id"] and e.get("working") is False)
        history = self.history(session) if prompt else None
        return session, {"ack": ack, "history": history, "events": self.events[offset:]}

    def archive(self, session):
        self.send("archive_session", session_id=session["id"], agent=session["agent"], source_path=session["source_path"], kill_process=True)
        return self.wait(lambda e: e["event"] == "session_archived" and e["session_id"] == session["id"], 5)

    def close(self):
        owned = descendants(self.proc.pid)
        kill_group(self.proc)
        for pid in owned:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        self.reader.join(timeout=2)
        self.err_reader.join(timeout=2)
        for stream in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            stream.close()

    def __enter__(self):
        self.send("hello", client_version="0.1.0")
        ack = self.wait(lambda e: e["event"] == "hello_ack", 5)
        if ack["event"] != "hello_ack":
            self.close()
            raise RuntimeError("daemon handshake failed")
        return self

    def __exit__(self, *args):
        self.close()


def assistant_text(history):
    return "\n".join(m.get("text", "") for m in (history or {}).get("messages", []) if m.get("role") == "assistant")


def spawned_contract(evidence, token):
    ack = evidence.get("ack", {})
    session = ack.get("session", {})
    ended = any(e.get("session_id") == session.get("id") and e.get("working") is False
                for e in evidence.get("events", []))
    return (ack.get("event") == "session_spawned" and session.get("working") is True
            and ended and assistant_text(evidence.get("history")).strip() == token)


def new_reply(before, after):
    prior = {(m.get("id"), m.get("text")) for m in before.get("messages", []) if m.get("role") == "assistant"}
    return "\n".join(m.get("text", "") for m in after.get("messages", [])
                     if m.get("role") == "assistant" and (m.get("id"), m.get("text")) not in prior)


def force_send_ack(daemon, session, timeout=8):
    """Force-Send acknowledgement.

    A one-shot CLI answers with `prompt_status` (queued or sent). A live-stdin
    Antigravity host that resumed its own process answers with `send_accepted` only,
    so that event counts as `sent` instead of timing out into a false BUG.
    """
    event = daemon.wait(lambda e: e["event"] in ("prompt_status", "send_accepted")
                        and e.get("session_id") == session["id"], timeout)
    if event["event"] == "send_accepted":
        return {**event, "status": "sent"}
    return event


def observation(name, passed, evidence, ceiling=False):
    text = json.dumps(evidence).lower()
    blocked = any(s in text for s in ("weekly limit", "insufficient balance", "refresh_token_reused",
                                     "authentication failed", "not logged in", "unauthorized"))
    invalid_options = '"code": "invalid_options"' in text
    if passed:
        status = "PASS"
    elif invalid_options:
        status = "BUG"
    elif blocked:
        status = None
    else:
        status = "UPSTREAM_CEILING" if ceiling else "BUG"
    return {"name": name, "status": status,
            "blocker": "account quota/authentication; not a CLI capability ceiling" if status is None else None,
            "evidence": evidence}


def ground_truth(iso):
    results = {}
    for agent, name in AGENTS.items():
        binary = shutil.which(name, path=iso.env["PATH"])
        record = {"binary": binary, "version": None, "help": None, "support": {}}
        if binary:
            record["resolved_binary"] = str(Path(binary).resolve())
            record["sha256"] = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
            record["version"] = run_command([binary, "--version"], iso.env, iso.git)
            record["help"] = run_command([binary, "--help"], iso.env, iso.git)
            help_text = record["help"]["stdout"] + record["help"]["stderr"]
            if agent == "codex":
                record["exec_help"] = run_command([binary, "exec", "--help"], iso.env, iso.git)
                record["resume_help"] = run_command([binary, "exec", "resume", "--help"], iso.env, iso.git)
                help_text += record["exec_help"]["stdout"] + record["resume_help"]["stdout"]
            for capability, pattern in {
                "model": r"--model\b", "effort_thinking": r"--(?:effort|thinking)\b|reasoning_effort",
                "permissions": r"--(?:permission-mode|mode|sandbox|ask-for-approval|tools)\b",
                "resume": r"--(?:resume|conversation|session)\b|\bresume\b", "session_id": r"--session(?:-id)?\b",
                "image_file": r"--image\b|\[images|@file|file attachment|image", "skills": r"--skill\b|skills|slash command",
            }.items():
                record["support"][capability] = sorted(set(re.findall(r"[^\n]*(?:" + pattern + r")[^\n]*", help_text, re.I)))[:12]
            if agent == "pi":
                record["models"] = run_command([binary, "--list-models"], iso.env, iso.git, timeout=20)
        results[agent] = record
    return results


def direct_args(agent, binary, iso, prompt, options):
    model = options.get("model")
    effort = options.get("effort")
    permission = options.get("permission", "full_access")
    if agent == "antigravity":
        args = [binary, "--input-format", "stream-json", "--output-format", "stream-json"]
        if model or effort:
            family = model or "gemini-4-neon"
            suffix = {"low": "low", "high": "high", "max": "xhigh"}.get(effort, "high")
            args += ["--model", family + "-" + suffix]
        args += (["--dangerously-skip-permissions"] if permission == "full_access" else ["--mode", "auto" if permission == "auto" else "accept-edits"])
        return args + ["--print="], json.dumps({"event": "user", "message": {"role": "user", "content": prompt}}) + "\n"
    if agent == "claude":
        args = [binary, "--print", "--output-format", "stream-json", "--verbose", "--permission-mode",
                {"ask": "default", "auto": "acceptEdits", "full_access": "bypassPermissions"}[permission]]
        if effort:
            args += ["--effort", effort]
    elif agent == "codex":
        sandbox, approval = {"ask": ("read-only", "on-request"), "auto": ("workspace-write", "on-request"), "full_access": ("danger-full-access", "never")}[permission]
        args = [binary, "exec", "--json", "-c", f'sandbox_mode="{sandbox}"', "-c", f'approval_policy="{approval}"']
        if effort:
            args += ["-c", f'model_reasoning_effort="{"xhigh" if effort == "max" else effort}"']
    else:
        args = [binary, "--print", "--session", str(iso.git / "direct-pi.jsonl")]
        if effort:
            args += ["--thinking", effort]
    if model:
        args += ["--model", model]
    return args + ["--", prompt], None


PI_PROVIDER_ORDER = ("openai", "openai-codex", "anthropic", "vercel-ai-gateway")
PI_PREFERRED_MODELS = {
    "openai": ("openai/gpt-5.4", "openai/gpt-5.4-mini"),
    "openai-codex": ("openai-codex/gpt-6.1-sol", "openai-codex/gpt-5.4"),
}


def pi_provider_models(provider, listed):
    """Ordered candidate ids for one provider; openai is restricted to gpt-* ids."""
    models = list(listed.get(provider) or [])
    if provider == "openai":
        models = [m for m in models if m.startswith("openai/gpt-")]
    preferred = [m for m in PI_PREFERRED_MODELS.get(provider, ()) if m in models]
    return preferred + [m for m in models if m not in preferred]


def pick_pi_models(candidates, ready, listed):
    """First ready candidate with two distinct listed models -> (primary, secondary)."""
    for provider in candidates:
        if provider not in ready:
            continue
        picks = pi_provider_models(provider, listed)[:2]
        if len(picks) == 2:
            return picks[0], picks[1]
    return None, None


def pi_model_selection(iso, truth):
    """First ready provider (`pi auth check` in the isolated env) with two listed models.

    Candidates run in PI_PROVIDER_ORDER, then any further provider that appears in
    both the model listing and the isolated auth.json. Returns (primary, secondary,
    checks) where primary drives fallback/spawn/target switches and secondary drives
    mid-session model switches.
    """
    if not truth.get("binary"):
        return None, None, []
    listed = pi_models_by_provider((truth.get("models") or {}).get("stdout", ""))
    candidates = list(PI_PROVIDER_ORDER)
    try:
        configured = list(json.loads((iso.home / ".pi/agent/auth.json").read_text()))
    except (OSError, ValueError):
        configured = []
    candidates += [p for p in listed if p not in candidates and p in configured]
    checks, ready = [], set()
    for provider in candidates:
        result = run_command([truth["binary"], "auth", "check", "--provider", provider], iso.env, iso.git, timeout=20)
        checks.append({"provider": provider, "exit_code": result["exit_code"],
                       "stdout": result["stdout"][:200], "stderr": result["stderr"][:200]})
        if result["exit_code"] != 0 or "ready" not in result["stdout"].lower():
            continue
        ready.add(provider)
        if len(pi_provider_models(provider, listed)) >= 2:
            break  # First ready provider with two listed models wins.
    primary, secondary = pick_pi_models(candidates, ready, listed)
    return primary, secondary, checks


def pi_models_by_provider(text):
    """Ordered provider -> [provider/model] rows parsed from `pi --list-models` output."""
    models = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0] != "provider" and not parts[1].startswith("-") \
                and re.fullmatch(r"[a-z0-9][a-z0-9_-]*", parts[0]):
            models.setdefault(parts[0], []).append(parts[0] + "/" + parts[1])
    return models


def harness_probes(agent, binary, source_home, sanitizer, truth):
    results = []
    iso = Isolation(source_home, sanitizer)
    evidence = {"agent": agent, "checks": results, "isolation": {"home": str(iso.home)}}
    try:
        with iso, Daemon(binary, iso, sanitizer) as daemon:
            token = "PONG_42_" + agent.upper()
            prompt = f"Remember {token}. Reply with ONLY the exact token {token}"
            pi_primary, pi_secondary = None, None
            if agent == "pi":
                pi_primary, pi_secondary, pi_checks = pi_model_selection(iso, truth)
                evidence["pi_model_selection"] = {"primary": pi_primary, "secondary": pi_secondary, "checks": pi_checks}
            session, initial = daemon.spawn(agent, prompt)
            options = None
            initial_ok = spawned_contract(initial, token)
            if agent == "pi" and not initial_ok:
                fallback = pi_primary
                argv, stdin = direct_args(agent, truth["binary"], iso, prompt, {})
                initial["default_direct_diagnostic"] = run_command(argv, iso.env, iso.git, timeout=55, input_text=stdin)
                if fallback:
                    if session:
                        daemon.archive(session)
                    options = {"model": fallback}
                    session, retry = daemon.spawn(agent, prompt, options=options)
                    initial["authenticated_model_retry"] = {"model": fallback, "result": retry}
                    initial_ok = spawned_contract(retry, token)
            if not initial_ok:
                argv, stdin = direct_args(agent, truth["binary"], iso, prompt, options or {})
                initial["direct_cli"] = run_command(argv, iso.env, iso.git, timeout=55, input_text=stdin)
            results.append(observation("initial_prompt", initial_ok, initial))
            if session:
                follow = daemon.turn(session, "Return ONLY the exact token I asked you to remember on the first turn.", options)
                results.append(observation("resume", token in follow["reply"], follow))
                note = iso.git / "probe-note.txt"
                secret = "FILE_WORD_" + agent.upper() + "_731"
                note.write_text(secret)
                image = iso.git / "probe-image.png"
                image.write_bytes(PNG)
                rich = daemon.turn(session, f"Read the attached file and inspect the attached image. Reply with ONLY the word in the file followed by the image dimensions.\n{note}\n{image}", options)
                latest = rich["reply"]
                results.append(observation("file_image", secret in latest and bool(re.search(r"1\s*[x×,]\s*1|1.pixel|one.pixel", latest, re.I)), rich))
                # Queue and interrupt use the actual daemon protocol, not a direct CLI surrogate.
                #
                # The entry contract differs by harness on purpose: a live-stdin Antigravity host
                # takes a steer mid-turn, while every one-shot CLI queues it behind the turn.
                # Interrupt must then accept a Force-Send prompt instead of dropping the chat.
                start = len(daemon.events)
                daemon.send("send_prompt", session_id=session["id"], agent=agent, cwd=session["cwd"], text="Use a shell tool to run sleep 8, then reply WAIT_DONE.", options=options)
                daemon.wait(lambda e: e["event"] == "history_append" and e.get("working") is True, 5)
                daemon.send("steer_session", session_id=session["id"], agent=agent, cwd=session["cwd"], text="Reply with ONLY QUEUE_SECOND_42", options=options)
                steer_ack = daemon.wait(lambda e: e["event"] == "prompt_status" and e.get("session_id") == session["id"], 8)
                daemon.send("interrupt_session", session_id=session["id"], agent=agent)
                interrupted = daemon.wait(lambda e: e["event"] == "session_interrupted", 8)
                daemon.send("send_prompt", session_id=session["id"], agent=agent, cwd=session["cwd"], text="Reply with ONLY FORCE_THIRD_42", options=options)
                force_ack = force_send_ack(daemon, session)
                expected_entry = "sent" if agent == "antigravity" else "queued"
                queue_history = daemon.history(session)
                replies = assistant_text(queue_history)
                force_before_steer = replies.find("FORCE_THIRD_42") != -1 and (
                    replies.find("QUEUE_SECOND_42") == -1 or replies.find("FORCE_THIRD_42") < replies.find("QUEUE_SECOND_42"))
                results.append(observation("queue_interrupt",
                    steer_ack.get("status") == expected_entry
                    and interrupted.get("ok") is True
                    and force_ack.get("status") in ("queued", "sent"),
                    {"interrupt": interrupted, "steer": steer_ack, "force": force_ack,
                     "expected_entry": expected_entry, "force_replied_before_backlog": force_before_steer,
                     "history": queue_history, "events": daemon.events[start:]}))
                target_model = {"antigravity": "gemini-4-carbon", "pi": pi_secondary or pi_primary, "claude": "sonnet", "codex": "gpt-5.4"}[agent]
                changed = daemon.turn(session, "Return ONLY the token I asked you to remember on the first turn.", {**(options or {}), "model": target_model})
                results.append(observation("model_switch", token in changed["reply"], {"model": target_model, "turn": changed}))
                for effort in ("low", "high", "max"):
                    if initial_ok:
                        mid = daemon.turn(session, "Return ONLY the token I asked you to remember on the first turn.",
                                          {"model": target_model, "effort": effort})
                        results.append(observation("effort_mid_" + effort, token in mid["reply"], mid))
                    else:
                        results.append({"name": "effort_mid_" + effort, "status": None,
                                        "blocker": "initial prompt did not produce a usable assistant reply", "evidence": {}})
                renamed = "Renamed parity chat"
                old_bytes = Path(session["source_path"]).read_bytes() if Path(session["source_path"]).exists() else None
                daemon.send("rename_session", session_id=session["id"], agent=agent, source_path=session["source_path"], title=renamed)
                rename = daemon.wait(lambda e: e["event"] == "session_updated", 5)
                archive = daemon.archive(session)
                daemon.send("unarchive_session", session_id=session["id"])
                unarchive = daemon.wait(lambda e: e["event"] == "session_archived", 5)
                unchanged = old_bytes is not None and Path(session["source_path"]).read_bytes() == old_bytes
                results.append(observation("lifecycle", rename.get("session", {}).get("title") == renamed and archive.get("archived") is True and unarchive.get("archived") is False and unchanged, {"rename": rename, "archive": archive, "unarchive": unarchive, "transcript_unchanged": unchanged}))
            blank, blank_ev = daemon.spawn(agent, None)
            if blank:
                blank_ev["turn"] = daemon.turn(blank, "Reply with ONLY BLANK_42", options)
                daemon.archive(blank)
            results.append(observation("blank_first_turn", "BLANK_42" in blank_ev.get("turn", {}).get("reply", ""), blank_ev))
            nongit, nongit_ev = daemon.spawn(agent, "Reply with ONLY NONGIT_42", cwd=iso.nongit, options=options)
            if nongit:
                daemon.archive(nongit)
            results.append(observation("non_git", spawned_contract(nongit_ev, "NONGIT_42"), nongit_ev))
            # Each option is independently exercised; invalid options are not masked by a baseline failure.
            for field, values in (("effort", ("low", "high", "max")), ("permission", ("full_access", "auto", "ask"))):
                for value in values:
                    opts = {**(options or {}), field: value}
                    probe_session, ev = daemon.spawn(agent, "Reply with ONLY OPTION_42", options=opts)
                    if probe_session:
                        daemon.archive(probe_session)
                    ok = spawned_contract(ev, "OPTION_42")
                    if not ok:
                        argv, stdin = direct_args(agent, truth["binary"], iso, "Reply with ONLY OPTION_42", opts)
                        ev["direct_cli"] = run_command(argv, iso.env, iso.git, timeout=55, input_text=stdin)
                    results.append(observation(f"{field}_{value}", ok, ev))
            daemon.send("list_harnesses")
            choices = daemon.wait(lambda e: e["event"] == "harnesses", 5)
            daemon.send("list_commands", agent=agent, cwd=str(iso.git))
            commands = daemon.wait(lambda e: e["event"] == "commands", 5)
            results.append(observation("skills", any(c.get("name") == "parity-probe" for c in commands.get("items", [])), commands))
            results.append(observation("discovery", any(c["agent"] == agent for c in choices.get("choices", [])), {"harnesses": choices, "commands": commands}))
            if not initial_ok:
                for check in results:
                    dependent = check["name"] in ("resume", "file_image", "queue_interrupt", "model_switch")
                    account_blocked = results[0]["status"] is None and check["name"] in ("blank_first_turn", "non_git") and check["status"] != "PASS"
                    if dependent or account_blocked:
                        check["status"] = None
                        check["blocker"] = "initial prompt did not produce a usable assistant reply"
            evidence["protocol"] = {"requests": daemon.requests, "events": daemon.events, "stderr": daemon.stderr,
                                    "daemon_peak_rss_bytes": daemon.peak_rss_bytes}
    except Exception as exc:
        evidence["blocker"] = sanitizer.text(f"{type(exc).__name__}: {exc}")
    finally:
        evidence["isolation"]["cleaned"] = iso.closed
    return evidence


def descendants(pid):
    found = set()
    pending = [pid]
    while pending:
        parent = pending.pop()
        path = Path(f"/proc/{parent}/task/{parent}/children")
        with contextlib.suppress(OSError, ValueError):
            children = [int(p) for p in path.read_text().split()]
            found.update(children)
            pending.extend(children)
    return found


def switch_probe(agents, binary, source_home, sanitizer, truth):
    iso = Isolation(source_home, sanitizer)
    evidence = {"agents": agents, "checks": [], "isolation": {"home": str(iso.home)}}
    try:
        with iso, Daemon(binary, iso, sanitizer) as daemon:
            token = "SWITCH_MEMORY_" + "_".join(agents).upper() + "_42"
            pi_primary, pi_secondary = None, None
            if "pi" in agents:
                pi_primary, pi_secondary, pi_checks = pi_model_selection(iso, truth["pi"])
                evidence["pi_model_selection"] = {"primary": pi_primary, "secondary": pi_secondary, "checks": pi_checks}
            models = {"antigravity": "gemini-4-neon", "claude": "sonnet", "codex": "gpt-6.1-sol", "pi": pi_primary}
            session, initial = daemon.spawn(agents[0], f"Remember {token}. Reply with ONLY {token}", options={"model": models[agents[0]]})
            evidence["source_reply_verified"] = spawned_contract(initial, token)
            evidence["initial"] = initial
            if not session:
                evidence["blocker"] = "Source session was not created; switch cannot be requested"
                return evidence
            frozen = []
            for target_agent in agents[1:]:
                source = Path(session["source_path"])
                source_existed = source.exists()
                previous_bytes = source.read_bytes() if source_existed else b""
                source_history = daemon.history(session)
                context = {"turns": [{"role": m["role"], "text": m["text"]} for m in source_history.get("messages", [])][-24:]}
                old_agy = []
                if session["agent"] == "antigravity":
                    for pid in descendants(daemon.proc.pid):
                        with contextlib.suppress(OSError):
                            if b"agy" in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0]:
                                old_agy.append(pid)
                model = models[target_agent]
                if session["agent"] == target_agent:
                    model = {"antigravity": "gemini-4-carbon", "claude": "opus", "codex": "gpt-5.4", "pi": pi_secondary or pi_primary}[target_agent]
                daemon.send("switch_harness", session={**session, "working": False}, target={"agent": target_agent, "model": model, "label": target_agent}, context=context)
                ack = daemon.wait(lambda e: e["event"] == "harness_switched", 8)
                if ack["event"] != "harness_switched":
                    evidence["checks"].append(observation("switch_ack", False, ack))
                    break
                frozen.append((source, previous_bytes if source_existed else None))
                next_session = ack["session"]
                before = daemon.history(next_session, before_offset=source_history.get("file_size"), max_bytes=4096)
                turn = daemon.turn(next_session, "Return ONLY the exact SWITCH_MEMORY token I asked the previous assistant to remember.")
                text = turn["reply"]
                wrapper_clean = all("[Multibot handover]" not in m.get("text", "") for m in turn["history"].get("messages", []))
                leaked = [pid for pid in old_agy if Path(f"/proc/{pid}").exists()]
                unchanged = all((not path.exists()) if data is None else (path.exists() and path.read_bytes() == data) for path, data in frozen)
                handover_file = iso.home / ".multibot/handovers" / (next_session["id"] + ".handover-context.json")
                handover = json.loads(handover_file.read_text())
                base = handover["previous_end"]
                ranges = [m["source_byte_range"] for m in before.get("messages", []) if m.get("source_byte_range")]
                pagination_ok = (before["event"] == "history" and base == source_history.get("file_size")
                                 and bool(ranges) and all(end <= base for _, end in ranges))
                memory = token in text
                evidence["checks"].append(observation("switch_" + session["agent"] + "_" + target_agent,
                    memory and wrapper_clean and unchanged and not leaked and ack["event"] == "harness_switched" and pagination_ok,
                    {"ack": ack, "turn": turn, "pagination": before, "memory": memory,
                     "frozen_previous_end": base, "pagination_ok": pagination_ok,
                     "wrapper_stripped": wrapper_clean, "archived_bytes_unchanged": unchanged,
                     "old_agy_pids": old_agy, "leaked_agy_pids": leaked,
                     "source_existed": source_existed,
                     "source_sha256": hashlib.sha256(previous_bytes).hexdigest() if source_existed else None}))
                if leaked or not unchanged or not wrapper_clean:
                    evidence["checks"][-1]["status"] = "BUG"
                    evidence["checks"][-1]["blocker"] = None
                session = next_session
            evidence["protocol"] = {"requests": daemon.requests, "events": daemon.events, "stderr": daemon.stderr,
                                    "daemon_peak_rss_bytes": daemon.peak_rss_bytes}
    except Exception as exc:
        evidence["blocker"] = sanitizer.text(f"{type(exc).__name__}: {exc}")
    finally:
        evidence["isolation"]["cleaned"] = iso.closed
    return evidence


def tier_a_results():
    results = {}
    for profile in ("parity", "parity-bugs"):
        path = REPO / "target/nextest" / profile / "junit.xml"
        if not path.exists():
            continue
        root = ET.parse(path).getroot()
        for case in root.iter("testcase"):
            name = case.attrib.get("name", "").split("::")[-1]
            if not name.startswith("parity_") or case.find("skipped") is not None:
                continue
            failure = case.find("failure")
            if failure is None:
                failure = case.find("error")
            results[name] = {"name": name, "status": "PASS" if failure is None else "BUG",
                             "time_s": float(case.attrib.get("time", 0)), "source": str(path),
                             "failure": "" if failure is None else "".join(failure.itertext())}
    return results


def aggregate(required, observations):
    observed = [observations[name] for name in required if name in observations]
    missing = sorted(name for name in required if name not in observations or observations[name]["status"] is None)
    statuses = {o["status"] for o in observed}
    # A concrete bug is still a bug when other checks are unavailable.
    status = "BUG" if "BUG" in statuses else (None if missing else ("UPSTREAM_CEILING" if "UPSTREAM_CEILING" in statuses else "PASS"))
    return {"status": status, "verification": "INCONCLUSIVE" if missing else "COMPLETE", "missing": missing, "evidence": observed}


def validate_registry(registry):
    axes = {"chat_conduct", "queuing", "model_switching", "effort_levels", "permissions",
            "attachments_rich_input", "lifecycle_isolation"}
    expected_cells = {(agent, axis) for agent in AGENTS for axis in axes}
    expected_switches = {(a, b) for a in AGENTS for b in AGENTS}
    expected_chains = {("antigravity", "claude", "pi"), ("antigravity", "codex", "antigravity"),
                       ("pi", "codex", "claude"), ("claude", "antigravity", "codex")}
    for section, expected, keys in (("cells", expected_cells, ("agent", "axis")),
                                    ("switches", expected_switches, ("from", "to")),
                                    ("chains", expected_chains, None)):
        entries = registry[section]
        actual = [tuple(entry[k] for k in keys) if keys else tuple(entry["agents"]) for entry in entries]
        if len(actual) != len(expected) or set(actual) != expected:
            raise ValueError(f"{section}: duplicate or missing contract")
    sources = "\n".join((REPO / path).read_text() for path in (
        "crates/multibotd/src/process/tests/parity_matrix.rs",
        "crates/multibot-desktop/src/chat_view_tests/parity_matrix.rs"))
    declared = set(re.findall(r"\bparity_\w+\b", sources))
    for section in ("cells", "switches", "chains"):
        for entry in registry[section]:
            if not entry["tests"] or not set(entry["tests"]) <= declared:
                raise ValueError(f"{section}: missing test declaration")


def make_scorecard(registry, tier_a, live, cli_only):
    result = {"reference": "antigravity", "cli_only": cli_only, "cells": [], "switches": [], "chains": [],
              "cli_ground_truth": "cli-ground-truth.json",
              "bug_reproducers": [r for r in tier_a.values() if r["status"] == "BUG"]}
    axis_live = {
        "chat_conduct": ["initial_prompt", "resume", "blank_first_turn", "non_git"],
        "queuing": ["queue_interrupt"], "model_switching": ["discovery", "model_switch"],
        "effort_levels": ["effort_low", "effort_high", "effort_max", "effort_mid_low", "effort_mid_high", "effort_mid_max"],
        "permissions": ["permission_full_access", "permission_auto", "permission_ask"],
        "attachments_rich_input": ["file_image", "skills"], "lifecycle_isolation": ["lifecycle"],
    }
    for cell in registry["cells"]:
        observations = dict(tier_a)
        for item in live.get("harnesses", {}).get(cell["agent"], {}).get("checks", []):
            observations["live_" + item["name"]] = item
        required = cell["tests"] + ["live_" + n for n in axis_live[cell["axis"]]]
        result["cells"].append({**cell, **aggregate(required, observations)})
    for section in ("switches", "chains"):
        for contract in registry[section]:
            agents = [contract["from"], contract["to"]] if section == "switches" else contract["agents"]
            key = "->".join(agents)
            probe = live.get(section, {}).get(key)
            observations = dict(tier_a)
            required_live = ["live_" + key + "_hop_" + str(i) for i in range(len(agents) - 1)]
            if probe:
                # A switch can only credit hops that started from a usable source reply. When
                # turn 1 failed on quota/auth, every hop is INCONCLUSIVE, never a fabricated PASS.
                source_verified = probe.get("source_reply_verified") is True
                blocker = probe.get("blocker") or "source harness produced no verified first reply"
                for i, check in enumerate(probe.get("checks", [])):
                    if i < len(required_live):
                        hop = {**check, "source_reply_verified": probe.get("source_reply_verified")}
                        if not source_verified and hop.get("status") == "PASS":
                            hop["status"] = None
                            hop["blocker"] = blocker
                        observations[required_live[i]] = hop
                if not source_verified:
                    for name in required_live:
                        observations.setdefault(name, {"name": name, "status": None, "blocker": blocker,
                                                      "source_reply_verified": probe.get("source_reply_verified"),
                                                      "evidence": {}})
            result[section].append({**contract, **aggregate(contract["tests"] + required_live, observations)})
    result["counts"] = {}
    for section in ("cells", "switches", "chains"):
        result["counts"][section] = {status: sum(c["status"] == status for c in result[section]) for status in ("PASS", "BUG", "UPSTREAM_CEILING")}
        result["counts"][section]["UNCLASSIFIED"] = sum(c["status"] is None for c in result[section])
        result["counts"][section]["INCONCLUSIVE"] = sum(c["verification"] == "INCONCLUSIVE" for c in result[section])
    result["complete"] = all(c["verification"] == "COMPLETE" for section in ("cells", "switches", "chains") for c in result[section])
    return result


def write_reports(out, scorecard, sanitizer):
    scorecard = sanitizer.obj(scorecard)
    (out / "scorecard.json").write_text(json.dumps(scorecard, indent=2) + "\n")
    reproducers = ["# Ignored bug reproducers", "", "Exact assertion output from the JUnit evidence.", ""]
    for bug in scorecard["bug_reproducers"]:
        reproducers += ["## " + bug["name"], "", "```text", bug["failure"], "```", ""]
    (out / "ignored-reproducers.md").write_text("\n".join(reproducers))
    lines = ["# Harness parity scorecard", "", "Reference: Antigravity. No production fixes.", "",
             "Complete" if scorecard["complete"] else "INCOMPLETE: missing observations are listed, not credited as passes or upstream ceilings.", "",
             "| Area | PASS | BUG | UPSTREAM_CEILING | Unclassified | Missing observations |", "| --- | ---: | ---: | ---: | ---: | ---: |"]
    for section, counts in scorecard["counts"].items():
        lines.append("| " + section + " | " + " | ".join(str(counts[s]) for s in ("PASS", "BUG", "UPSTREAM_CEILING", "UNCLASSIFIED", "INCONCLUSIVE")) + " |")
    for section in ("cells", "switches", "chains"):
        lines += ["", "## " + section.title(), "", "| Contract | Status | Missing | Evidence |", "| --- | --- | --- | --- |"]
        for index, cell in enumerate(scorecard[section]):
            name = (cell["agent"] + "/" + cell["axis"]) if section == "cells" else (" → ".join(cell["agents"]) if section == "chains" else cell["from"] + " → " + cell["to"])
            refs = ", ".join(e.get("name", "") for e in cell["evidence"])
            lines.append(f"| {name} | {cell['status'] or 'INCONCLUSIVE'} | {', '.join(cell['missing'])} | {refs}; scorecard.json /{section}/{index} |")
    lines += ["", "## Evidence", "", "Exact CLI versions/help, requests/replies, exits and sanitized stderr are in `cli-ground-truth.json`, `live-observations.json` and `scorecard.json`.",
              "", "A passing subcheck does not imply a passing whole axis. Infrastructure/authentication failures are not automatically upstream CLI ceilings.",
              "", "Tier A exercises headless desktop behavior. Native Windows GPU usage is not measured by this Linux runner."]
    (out / "scorecard.md").write_text("\n".join(lines) + "\n")


class Controls(unittest.TestCase):
    def test_registry_completeness_and_negative_controls(self):
        original = json.loads((REPO / "scripts/harness-parity-contract.json").read_text())
        validate_registry(original)
        for section in ("cells", "switches", "chains"):
            for mutation in ("omit", "duplicate", "unknown_test"):
                changed = json.loads(json.dumps(original))
                if mutation == "omit":
                    changed[section].pop()
                elif mutation == "duplicate":
                    changed[section][-1] = changed[section][0]
                else:
                    changed[section][0]["tests"] = ["parity_nonexistent_negative_control"]
                with self.assertRaises(ValueError, msg=f"{section}/{mutation}"):
                    validate_registry(changed)

    def test_missing_is_not_pass(self):
        self.assertIsNone(aggregate(["required"], {})["status"])

    def test_known_bug_is_not_pass(self):
        self.assertEqual(aggregate(["x"], {"x": {"status": "BUG"}})["status"], "BUG")

    def test_user_echo_does_not_prove_reply(self):
        self.assertEqual(assistant_text({"messages": [{"role": "user", "text": "PONG_42"}]}), "")

    def test_redaction(self):
        sanitizer = Sanitizer()
        sanitizer.learn('{"access_token":"FAKE_SECRET_987654321"}')
        self.assertNotIn("FAKE_SECRET", sanitizer.text("Bearer FAKE_SECRET_987654321"))
        self.assertNotIn("sk-test", sanitizer.text("sk-test987654321"))

    def test_spawn_requires_working_true_then_false_and_real_reply(self):
        evidence = {"ack": {"event": "session_spawned", "session": {"id": "s", "working": True}},
                    "events": [{"session_id": "s", "working": False}],
                    "history": {"messages": [{"id": "a", "role": "assistant", "text": "PONG_42"}]}}
        self.assertTrue(spawned_contract(evidence, "PONG_42"))
        evidence["events"] = []
        self.assertFalse(spawned_contract(evidence, "PONG_42"))
        evidence["events"] = [{"session_id": "s", "working": False}]
        evidence["ack"]["session"]["working"] = False
        self.assertFalse(spawned_contract(evidence, "PONG_42"))
        evidence["ack"]["session"]["working"] = True
        evidence["history"]["messages"][0]["role"] = "user"
        self.assertFalse(spawned_contract(evidence, "PONG_42"))

    def test_old_reply_cannot_prove_resume(self):
        history = {"messages": [{"id": "old", "role": "assistant", "text": "PONG_42"}]}
        self.assertEqual(new_reply(history, history), "")
        after = {"messages": history["messages"] + [{"id": "new", "role": "assistant", "text": "PONG_42"}]}
        self.assertEqual(new_reply(history, after), "PONG_42")

    def test_account_failure_is_not_app_bug_or_cli_ceiling(self):
        result = observation("auth", False, {"stderr": "refresh_token_reused"})
        self.assertIsNone(result["status"])
        self.assertEqual(aggregate(["auth"], {"auth": result})["verification"], "INCONCLUSIVE")

    def test_pi_selection_prefers_ready_openai_and_skips_unready_codex(self):
        listed = {"openai": ["openai/gpt-5.4", "openai/gpt-5.4-mini"],
                  "openai-codex": ["openai-codex/gpt-6.1-sol", "openai-codex/gpt-5.4"]}
        self.assertEqual(pick_pi_models(PI_PROVIDER_ORDER, {"openai"}, listed),
                         ("openai/gpt-5.4", "openai/gpt-5.4-mini"))
        # openai is ready but lists no gpt models; the unready codex pair stays unpicked.
        self.assertEqual(pick_pi_models(PI_PROVIDER_ORDER, {"openai"}, {"openai": []}), (None, None))

    def test_pi_selection_falls_back_to_codex_pair_then_none(self):
        listed = {"openai-codex": ["openai-codex/gpt-5.4", "openai-codex/gpt-6.1-sol"]}
        self.assertEqual(pick_pi_models(PI_PROVIDER_ORDER, {"openai-codex"}, listed),
                         ("openai-codex/gpt-6.1-sol", "openai-codex/gpt-5.4"))
        self.assertEqual(pick_pi_models(PI_PROVIDER_ORDER, set(), listed), (None, None))

    def test_auth_allowlist_is_private_and_source_is_read_only(self):
        with tempfile.TemporaryDirectory() as source:
            source = Path(source)
            auth = source / ".codex/auth.json"
            history = source / ".codex/sessions/real.jsonl"
            history.parent.mkdir(parents=True)
            auth.write_text('{"access_token":"FAKE_PARITY_AUTH_123456789"}')
            history.write_text("DO_NOT_COPY_OR_CHANGE")
            before = {p.relative_to(source): p.read_bytes() for p in source.rglob("*") if p.is_file()}
            sanitizer = Sanitizer()
            with Isolation(source, sanitizer) as iso:
                copied = iso.home / ".codex/auth.json"
                self.assertEqual(copied.read_bytes(), auth.read_bytes())
                self.assertEqual(copied.stat().st_mode & 0o777, 0o600)
                self.assertFalse(copied.is_symlink())
                self.assertFalse((iso.home / ".codex/sessions").exists())
                self.assertEqual(sanitizer.text("FAKE_PARITY_AUTH_123456789"), "[REDACTED]")
            after = {p.relative_to(source): p.read_bytes() for p in source.rglob("*") if p.is_file()}
            self.assertEqual(before, after)

    def test_cleanup_on_exception(self):
        with tempfile.TemporaryDirectory() as source:
            iso = Isolation(Path(source), Sanitizer())
            try:
                with iso:
                    raise RuntimeError("negative control")
            except RuntimeError:
                pass
            self.assertFalse(iso.home.exists())

    def test_embedded_png_is_a_real_image(self):
        self.assertEqual(PNG[:8], b"\x89PNG\r\n\x1a\n")
        index, chunks = 8, []
        while index < len(PNG):
            length = struct.unpack(">I", PNG[index:index + 4])[0]
            kind = PNG[index + 4:index + 8]
            body = PNG[index + 8:index + 8 + length]
            crc = struct.unpack(">I", PNG[index + 8 + length:index + 12 + length])[0]
            self.assertEqual(crc, zlib.crc32(kind + body) & 0xFFFFFFFF, kind)
            chunks.append((kind, body))
            index += 12 + length
        self.assertEqual(index, len(PNG))
        self.assertEqual([kind for kind, _ in chunks], [b"IHDR", b"IDAT", b"IEND"])
        width, height, depth, colour = struct.unpack(">IIBB", chunks[0][1][:10])
        self.assertEqual((width, height, depth, colour), (1, 1, 8, 2))
        # The IDAT payload must be a real zlib stream that unfilters to one RGB pixel.
        self.assertEqual(len(zlib.decompress(chunks[1][1])), 1 + 3)

    def test_unverified_source_switch_cannot_pass(self):
        registry = {"cells": [], "chains": [],
                    "switches": [{"from": "antigravity", "to": "pi", "tests": []}]}
        live = {"switches": {"antigravity->pi": {"source_reply_verified": False,
                                              "blocker": "weekly limit",
                                              "checks": [{"name": "hop", "status": "PASS", "evidence": {}}]}}}
        card = make_scorecard(registry, {}, live, False)
        switch = card["switches"][0]
        self.assertIsNone(switch["status"])
        self.assertEqual(switch["verification"], "INCONCLUSIVE")
        self.assertIn("live_antigravity->pi_hop_0", switch["missing"])
        self.assertTrue(all(e["status"] is None for e in switch["evidence"]))
        # A verified source still lets the same hop pass, so the gate is not blanket denial.
        live["switches"]["antigravity->pi"].update(source_reply_verified=True, blocker=None)
        self.assertEqual(make_scorecard(registry, {}, live, False)["switches"][0]["status"], "PASS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--multibotd", type=Path, default=REPO / "target/release/multibotd")
    parser.add_argument("--out-dir", type=Path, default=Path("/tmp/harness-parity-report"))
    parser.add_argument("--cli-only", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(Controls)
        return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1
    global DEADLINE
    DEADLINE = time.monotonic() + 540
    for signum in (signal.SIGTERM, signal.SIGINT):
        signal.signal(signum, lambda *_: STOP.set())
    source_home = Path.home()
    sanitizer = Sanitizer()
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True, mode=0o700)
    registry = json.loads((REPO / "scripts/harness-parity-contract.json").read_text())
    validate_registry(registry)
    live = {"harnesses": {}, "switches": {}, "chains": {}}
    try:
        iso = Isolation(source_home, sanitizer)
        with iso:
            truth = sanitizer.obj(ground_truth(iso))
        truth["isolation"] = {"home": str(iso.home), "cleaned": iso.closed}
        (out / "cli-ground-truth.json").write_text(json.dumps(truth, indent=2) + "\n")
        if not args.cli_only:
            binary = args.multibotd.resolve(strict=True)
            # Separate HOME per daemon avoids metadata races between probe lanes.
            with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
                futures = {pool.submit(harness_probes, agent, binary, source_home, sanitizer, truth[agent]): agent for agent in AGENTS if truth[agent]["binary"]}
                for future in concurrent.futures.as_completed(futures):
                    agent = futures[future]
                    live["harnesses"][agent] = future.result()
                    (out / "live-observations.json").write_text(json.dumps(sanitizer.obj(live), indent=2) + "\n")
                futures = {}
                for contract in registry["switches"]:
                    agents = [contract["from"], contract["to"]]
                    futures[pool.submit(switch_probe, agents, binary, source_home, sanitizer, truth)] = ("switches", "->".join(agents))
                for contract in registry["chains"]:
                    agents = contract["agents"]
                    futures[pool.submit(switch_probe, agents, binary, source_home, sanitizer, truth)] = ("chains", "->".join(agents))
                for future in concurrent.futures.as_completed(futures):
                    section, key = futures[future]
                    live[section][key] = future.result()
                    (out / "live-observations.json").write_text(json.dumps(sanitizer.obj(live), indent=2) + "\n")
    except Exception as exc:
        live["runner_blocker"] = sanitizer.text(f"{type(exc).__name__}: {exc}")
    finally:
        (out / "live-observations.json").write_text(json.dumps(sanitizer.obj(live), indent=2) + "\n")
        scorecard = make_scorecard(registry, tier_a_results(), live, args.cli_only)
        scorecard["live_evidence"] = "live-observations.json"
        scorecard["source_sha256"] = {str(path.relative_to(REPO)): hashlib.sha256(path.read_bytes()).hexdigest()
                                     for path in sorted(REPO.glob("crates/**/*.rs"))}
        scorecard["contract_sha256"] = hashlib.sha256((REPO / "scripts/harness-parity-contract.json").read_bytes()).hexdigest()
        scorecard["probe_sha256"] = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
        if args.multibotd.is_file():
            scorecard["daemon_sha256"] = hashlib.sha256(args.multibotd.read_bytes()).hexdigest()
        for profile, name in (("parity", "tier-a.xml"), ("parity-bugs", "tier-a-bugs.xml")):
            xml = REPO / "target/nextest" / profile / "junit.xml"
            if xml.exists():
                (out / name).write_text(sanitizer.text(xml.read_text()))
        write_reports(out, scorecard, sanitizer)
    print(json.dumps({"complete": scorecard["complete"], "counts": scorecard["counts"], "reports": [str(out / "scorecard.json"), str(out / "scorecard.md")]}))
    return 0 if args.cli_only or scorecard["complete"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
