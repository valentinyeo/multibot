#!/usr/bin/env python3
"""Stop hook: block replies that misstate Multibot keyboard shortcuts.

The source of truth is crates/multibot-keys/src/lib.rs. This guard reads it
dynamically so advice to Valentin always names the real binding.

check-shortcut-claims.py            hook mode, reads hook JSON on stdin
check-shortcut-claims.py --self-test
"""
import json
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
KEYS_SOURCE = REPO_ROOT / "crates" / "multibot-keys" / "src" / "lib.rs"

CTRL_N = re.compile(r"\bctrl\s*(?:\+|-)?\s*n\b", re.I)
CTRL_SHIFT_N = re.compile(r"\bctrl\s*(?:\+|-)?\s*shift\s*(?:\+|-)?\s*n\b", re.I)
CTRL_W = re.compile(r"\bctrl\s*(?:\+|-)?\s*w\b", re.I)

NEW_CHAT_TOPIC = re.compile(
    r"\b(new|create|start|open|draft)\b[^.;\n]{0,30}\b(chat|session|conversation|draft|project)\b"
    r"|\bnew project chat\b"
    r"|\bdraft\b",
    re.I,
)
NEW_WINDOW_TOPIC = re.compile(
    r"\b(new|create|start|open|draft)\b[^.;\n]{0,30}\b(chat|session|conversation|draft|window)\b"
    r"|\bnew project chat\b"
    r"|\bdraft\b",
    re.I,
)
CLOSE_CHAT_TOPIC = re.compile(
    r"\b(close|closing|delete|deleting|dissolve|dissolving|remove|end|kill|terminate)\b"
    r"[^.;\n]{0,30}\b(chat|session|conversation)\b",
    re.I,
)

REQUIRED_IDS = (
    "system.new_window",
    "session.new",
    "session.new_alt",
    "room.new",
    "browser.close_tab",
    "session.delete",
)


def load_bindings(path=KEYS_SOURCE):
    """Return {id: (display, gpui_key)} parsed from SHORTCUTS in lib.rs."""
    text = Path(path).read_text(encoding="utf-8")
    bindings = {}
    spec_re = re.compile(
        r'shortcutspec\s*\{(?P<body>.*?)\}',
        re.I | re.S,
    )
    for match in spec_re.finditer(text):
        body = match.group("body")
        id_match = re.search(r'\bid:\s*"([^"]+)"', body)
        if not id_match:
            continue
        display_match = re.search(r'\bdisplay:\s*"([^"]+)"', body)
        key_match = re.search(r'\bgpui_key:\s*"([^"]+)"', body)
        if not display_match or not key_match:
            continue
        bindings[id_match.group(1)] = (display_match.group(1), key_match.group(1))
    return bindings


def check_reply(text, bindings):
    issues = []
    for raw in re.split(r"[.\n!?]+", text or ""):
        sentence = raw.strip()
        if not sentence:
            continue
        low = sentence.lower()

        # (a) Ctrl+N is system.new_window, never a new chat.
        if CTRL_N.search(sentence) and NEW_CHAT_TOPIC.search(sentence):
            contrasted = any(
                phrase in low
                for phrase in ("not ", "instead of", "rather than", "window")
            )
            if not contrasted:
                win_display, win_key = bindings.get(
                    "system.new_window", ("Ctrl+N", "ctrl-n")
                )
                new_chat, new_chat_key = bindings.get(
                    "session.new", ("Ctrl+T", "ctrl-t")
                )
                new_alt, new_alt_key = bindings.get(
                    "session.new_alt", ("Alt+T", "alt-t")
                )
                issues.append(
                    f"Wrong shortcut: {win_display} ({win_key}) is system.new_window "
                    f"(opens a new OS window), not a new chat. For a new chat use "
                    f"{new_chat} (session.new, {new_chat_key}) or {new_alt} "
                    f"(session.new_alt, {new_alt_key}). See crates/multibot-keys/src/lib.rs."
                )

        # (b) Ctrl+Shift+N is room.new, never a new chat/session/window.
        if CTRL_SHIFT_N.search(sentence) and NEW_WINDOW_TOPIC.search(sentence):
            if "room" not in low:
                room_display, room_key = bindings.get(
                    "room.new", ("Ctrl+Shift+N", "ctrl-shift-n")
                )
                issues.append(
                    f"Wrong shortcut: {room_display} ({room_key}) is room.new "
                    f"(Create a Room), not a new chat, session, or window. See "
                    f"crates/multibot-keys/src/lib.rs."
                )

        # (c) Ctrl+W is browser.close_tab, never deleting/closing a chat session.
        if CTRL_W.search(sentence) and CLOSE_CHAT_TOPIC.search(sentence):
            contrasted = any(phrase in low for phrase in ("browser", "tab"))
            if not contrasted:
                close_display, close_key = bindings.get(
                    "browser.close_tab", ("Ctrl+W", "ctrl-w")
                )
                delete_display, delete_key = bindings.get(
                    "session.delete", ("Ctrl+Shift+W", "ctrl-shift-w")
                )
                issues.append(
                    f"Wrong shortcut: {close_display} ({close_key}) is "
                    f"browser.close_tab (closes a browser tab). To dissolve a session "
                    f"use {delete_display} (session.delete, {delete_key}). See "
                    f"crates/multibot-keys/src/lib.rs."
                )
    return issues


def self_test():
    bindings = load_bindings()
    missing = [i for i in REQUIRED_IDS if i not in bindings]
    if missing:
        print(f"check-shortcut-claims self-test FAILED missing bindings: {missing}")
        sys.exit(1)
    expected = {
        "system.new_window": ("Ctrl+N", "ctrl-n"),
        "session.new": ("Ctrl+T", "ctrl-t"),
        "session.new_alt": ("Alt+T", "alt-t"),
        "room.new": ("Ctrl+Shift+N", "ctrl-shift-n"),
        "browser.close_tab": ("Ctrl+W", "ctrl-w"),
        "session.delete": ("Ctrl+Shift+W", "ctrl-shift-w"),
    }
    for key, want in expected.items():
        if bindings[key] != want:
            print(
                f"check-shortcut-claims self-test FAILED binding drift: "
                f"{key}={bindings[key]!r}, expected {want!r}"
            )
            sys.exit(1)

    caught = [
        "Press Ctrl+N for a new chat, click the project folder pill, type your new folder name, and pick Create folder on Contabo.",
        "Hit ctrl-n to start a new session.",
        "Press Ctrl + N for a new conversation.",
        "Use Ctrl+N to open a new draft.",
        "Press Ctrl+Shift+N to start a new chat.",
        "Press Ctrl+Shift+N for a new session.",
        "Press Ctrl+Shift+N to open a new window.",
        "Press Ctrl+W to close the chat session.",
        "Use Ctrl+W to delete a chat.",
        "Press Ctrl+W to dissolve the session.",
    ]
    passed = [
        "Press Ctrl+T (or Alt+T) for a new chat, click the project folder pill, type your new folder name, and pick Create folder on Contabo.",
        "Ctrl+N opens a new Multibot window, while Ctrl+T opens a new chat.",
        "Press Ctrl+Shift+W to dissolve the session, or Ctrl+W to close a browser tab.",
        "Press Ctrl+Shift+N to create a Room.",
        "Ctrl+N is not for a new chat; use Ctrl+T instead.",
        "Ctrl+W closes a browser tab, not a chat session.",
    ]

    bad = []
    for text in caught:
        if not check_reply(text, bindings):
            bad.append(f"MISSED: {text}")
    for text in passed:
        issues = check_reply(text, bindings)
        if issues:
            bad.append(f"FALSE POSITIVE: {text} -> {issues}")

    if bad:
        print("check-shortcut-claims self-test FAILED")
        for item in bad:
            print(item)
        sys.exit(1)
    print("check-shortcut-claims self-test ok")
    sys.exit(0)


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    try:
        data = json.load(sys.stdin)
        if data.get("stop_hook_active"):
            sys.exit(0)
        reply = (
            data.get("last_assistant_message")
            or data.get("message")
            or ""
        )
        if not reply:
            sys.exit(0)
        issues = check_reply(reply, load_bindings())
        if not issues:
            sys.exit(0)
    except Exception:
        sys.exit(0)
    reason = (
        "Your reply misstates a Multibot keyboard shortcut. Read "
        "crates/multibot-keys/src/lib.rs before advising on shortcuts.\n"
        + "\n".join(issues)
    )
    print(json.dumps({"decision": "block", "reason": reason}))
    sys.exit(0)


if __name__ == "__main__":
    main()
