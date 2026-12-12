#!/usr/bin/env python3
"""Fake ACP agent for the acp.rs and bots tests.

Speaks newline-delimited JSON-RPC 2.0 on stdio. Behavior is selected by the
FAKE_ACP_CASE environment variable. When FAKE_ACP_LOG names a file, one JSON
event per line is appended to it (session_new, session_load, prompt with the
prompt text, session_close, session_cancel, agent_response); FAKE_ACP_PIDFILE
receives the process id at startup, and FAKE_ACP_CHILD_PIDFILE receives the
grandchild's pid for the with_grandchild case. The gate case holds its prompt
until the file named by FAKE_ACP_GATE exists (it gives up after 30 s). The send
case runs `gokoc bot send --to $FAKE_ACP_SEND_TO --type $FAKE_ACP_SEND_TYPE
--text "Please check the build"` with $GOKO_CLI on every prompt that carries
neither a <bot-request> nor a <bot-request-answer> block, logs the result as a
gokoc event, and then finishes the prompt normally; FAKE_ACP_SEND_TYPE defaults
to handoff, and a missing GOKO_CLI file logs code -1.
"""

import json
import os
import subprocess
import sys
import time

PIDFILE = os.environ.get("FAKE_ACP_PIDFILE")
if PIDFILE:
    with open(PIDFILE, "w") as handle:
        handle.write(str(os.getpid()))

LOG = os.environ.get("FAKE_ACP_LOG")
CASE = os.environ.get("FAKE_ACP_CASE", "ok")

CHILD_PIDFILE = os.environ.get("FAKE_ACP_CHILD_PIDFILE")
if CASE == "with_grandchild" and CHILD_PIDFILE:
    # Like a wrapper such as `npx`: a long-lived child in our process group.
    grandchild = subprocess.Popen(
        ["sleep", "300"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    with open(CHILD_PIDFILE, "w") as handle:
        handle.write(str(grandchild.pid))

_sessions = 0
_prompts = 0
_usage_prompts = 0
_compact_prompts = 0
_configs = {}
CONFIG_CASES = ("config", "config_noload")
OPTION_CASES = CONFIG_CASES + ("perm_options", "perm_kinds", "perm_repeat", "team_pm", "team_dev", "team_qa", "team_chat")


def choice(value, name):
    return {"value": value, "name": name}


def config_result(session_id):
    config = _configs.setdefault(
        session_id, {"engine": "default-model", "reasoning": "low", "access": "default"}
    )
    return {
        "configOptions": [
            {
                "type": "select", "id": "engine", "category": "model", "name": "Model",
                "currentValue": config["engine"],
                "options": [
                    choice("default-model", "Default Model"),
                    {"group": "more", "name": "More", "options": [
                        choice("fast", "Fast"), choice("accurate", "Accurate"),
                    ]},
                    choice("local", "Local"),
                ],
            },
            {
                "type": "select", "id": "reasoning", "category": "thought_level", "name": "Effort",
                "currentValue": config["reasoning"],
                "options": [choice("low", "Low"), choice("high", "High")],
            },
            {
                "type": "select", "id": "access", "category": "mode", "name": "Mode",
                "currentValue": config["access"],
                "options": [choice("default", "Default"), choice("plan", "Plan"),
                            choice("ask", "Read only"), choice("accept-edits", "Accept edits")],
            },
            {"type": "boolean", "id": "speed", "name": "Speed", "currentValue": False},
        ]
    }


def set_config_option(request_id, params):
    session_id = params.get("sessionId")
    config_id = params.get("configId")
    value = params.get("value")
    log({"event": "set_config_option", "configId": config_id, "value": value})
    options = next(
        (option.get("options", []) for option in config_result(session_id)["configOptions"]
         if option["id"] == config_id),
        [],
    )
    if value not in [item["value"] for group in options for item in group.get("options", [group])]:
        send({"jsonrpc": "2.0", "id": request_id,
              "error": {"code": -32602, "message": "unlisted option value"}})
        return
    _configs[session_id][config_id] = value
    send({"jsonrpc": "2.0", "id": request_id, "result": config_result(session_id)})


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def log(event):
    if LOG:
        with open(LOG, "a") as handle:
            handle.write(json.dumps(event) + "\n")


if LOG:
    log(
        {
            "event": "env",
            "GOKO_BOT_CAPABILITY": os.environ.get("GOKO_BOT_CAPABILITY"),
            "GOKO_BOT_ID": os.environ.get("GOKO_BOT_ID"),
            "GOKO_BOT_CHAT_ID": os.environ.get("GOKO_BOT_CHAT_ID"),
            "GOKO_BOT_TURN_ID": os.environ.get("GOKO_BOT_TURN_ID"),
            "GOKO_CLI": os.environ.get("GOKO_CLI"),
            "GOKO_HOME": os.environ.get("GOKO_HOME"),
        }
    )


def noise():
    if CASE == "noise":
        sys.stdout.write("this is not json\n{also not json\n")
        sys.stdout.flush()


def initialize(request_id):
    result = {
        "protocolVersion": 1,
        "agentCapabilities": {"sessionCapabilities": {"close": {}}},
        "authMethods": [],
    }
    if CASE == "load" or CASE in CONFIG_CASES:
        result["agentCapabilities"]["loadSession"] = True
    if CASE in CONFIG_CASES:
        result["agentCapabilities"]["sessionCapabilities"]["delete"] = {}
    if CASE == "auth_fail":
        result["authMethods"] = [
            {"id": "login", "name": "Login with fake", "description": "fake login"}
        ]
    send({"jsonrpc": "2.0", "id": request_id, "result": result})
    if CASE == "crash_after_init":
        sys.exit(0)


def new_session(request_id, params):
    global _sessions
    if CASE == "auth_fail":
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32000, "message": "authentication required"},
            }
        )
        return
    _sessions += 1
    session_id = "sess-%d" % _sessions
    log({"event": "session_new", "sessionId": session_id, "cwd": params.get("cwd"),
         "meta": params.get("_meta"), "instruction_files": instruction_files(params.get("cwd"))})
    if CASE == "hang_new":
        return
    result = {"sessionId": session_id}
    if CASE in OPTION_CASES:
        result.update(config_result(session_id))
    send({"jsonrpc": "2.0", "id": request_id, "result": result})


def instruction_files(cwd):
    """The AGENTS.md and CLAUDE.md files a real agent would load: in the
    working folder and each folder above it, as Claude Code and Codex do."""
    found = []
    folder = os.path.abspath(cwd) if cwd else None
    while folder:
        for name in ("AGENTS.md", "CLAUDE.md"):
            path = os.path.join(folder, name)
            if os.path.isfile(path):
                found.append(path)
        parent = os.path.dirname(folder)
        folder = parent if parent != folder else None
    return found


def load_session(request_id, params):
    log(
        {
            "event": "session_load",
            "sessionId": params.get("sessionId"),
            "cwd": params.get("cwd"),
            "meta": params.get("_meta"),
        }
    )
    if os.environ.get("FAKE_ACP_LOAD_FAIL"):
        send({"jsonrpc": "2.0", "id": request_id,
              "error": {"code": -32002, "message": "session not found"}})
        return
    result = config_result(params.get("sessionId")) if CASE == "config" else {}
    send({"jsonrpc": "2.0", "id": request_id, "result": result})


def chunks_for(case):
    if case == "empty":
        return []
    if case == "fenced":
        return ["```\nfeat: ", "demo\n```"]
    if case == "refusal":
        return ["I cannot help with that."]
    return ["feat: ", "demo"]


def stop_for(case):
    return "refusal" if case == "refusal" else "end_turn"


def session_update(session_id, update):
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": update,
            },
        }
    )


def update(session_id, text):
    session_update(session_id, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text},
    })


def finish_prompt(request_id, session_id, case):
    for chunk in chunks_for(case):
        noise()
        update(session_id, chunk)
    noise()
    send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": stop_for(case)}})


def read_incoming():
    """One parsed stdin message, or None at EOF."""
    line = sys.stdin.readline()
    if not line:
        return None
    try:
        return json.loads(line)
    except ValueError:
        return {}


def send_request(text):
    """The send case: one gokoc bot send per prompt that is not a bot block."""
    if "<bot-request>" in text or "<bot-request-answer>" in text:
        return
    to = os.environ.get("FAKE_ACP_SEND_TO")
    if not to:
        return
    cli = os.environ.get("GOKO_CLI")
    if not cli or not os.path.exists(cli):
        log({"event": "gokoc", "code": -1, "stderr": "no GOKO_CLI"})
        return
    result = subprocess.run(
        [
            cli, "bot", "send", "--to", to,
            "--type", os.environ.get("FAKE_ACP_SEND_TYPE", "handoff"),
            "--text", "Please check the build",
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    log(
        {
            "event": "gokoc",
            "code": result.returncode,
            "stdout": result.stdout,
            "stderr": result.stderr,
        }
    )


def ask_agent(session_id, options):
    send(
        {
            "jsonrpc": "2.0",
            "id": 9001,
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": {"title": "Edit src/main.rs", "kind": "edit"},
                "options": options,
            },
        }
    )
    send(
        {
            "jsonrpc": "2.0",
            "id": 9002,
            "method": "fs/read_text_file",
            "params": {"sessionId": session_id, "path": "x"},
        }
    )


def wait_for_answers(session_id, request_id, options):
    """Answer the permission request (id 9001) from stdin, then finish."""
    while True:
        incoming = read_incoming()
        if incoming is None:
            return
        if "method" not in incoming and incoming.get("id") == 9001:
            log({"event": "agent_response", "response": incoming})
            option = (
                incoming.get("result", {}).get("outcome", {}).get("optionId")
            )
            if option == "deny":
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {"stopReason": "cancelled"},
                    }
                )
            else:
                finish_prompt(request_id, session_id, "ok")
            return


def prompt(request_id, params):
    global _prompts
    session_id = params.get("sessionId")
    text = "".join(
        str(part.get("text", "")) for part in params.get("prompt") or []
    )
    log({"event": "prompt", "sessionId": session_id, "text": text})
    # FAKE_ACP_USED="900,1000,400" reports one context size per prompt; the
    # last value repeats.
    used = os.environ.get("FAKE_ACP_USED")
    if used:
        global _usage_prompts
        values = used.split(",")
        value = int(values[min(_usage_prompts, len(values) - 1)])
        _usage_prompts += 1
        session_update(session_id, {"sessionUpdate": "usage_update", "used": value, "size": 200000})
    # FAKE_ACP_COMPACT="3" names the prompts (counted from 1) during which the
    # agent compacts and says so the way its ACP adapter does: Claude's by
    # default, Codex's with FAKE_ACP_COMPACT_STYLE=codex.
    compact = os.environ.get("FAKE_ACP_COMPACT")
    if compact:
        global _compact_prompts
        _compact_prompts += 1
        if str(_compact_prompts) in compact.split(","):
            if os.environ.get("FAKE_ACP_COMPACT_STYLE") == "codex":
                notes = ["Context compacted\n"]
            else:
                notes = ["Compacting...", "\n\nCompacting completed."]
            for note in notes:
                update(session_id, note)
    if CASE in ("team_pm", "team_dev", "team_qa"):
        import subprocess
        if CASE == "team_pm":
            gate = os.environ.get("FAKE_ACP_GATE")
            if gate:
                while not os.path.exists(gate):
                    time.sleep(0.05)
            if "INVALID_PLAN" in text:
                response = "Sure, I can help."
            elif '"answers":[]' in text and "NEEDS_CLARIFICATION" in text:
                response = {"decision": "clarify", "questions": ["Does shipping get a discount?"]}
            else:
                response = {"decision": "ready", "brief": "Fix the checkout total",
                            "criteria": ["Total is 74"], "use_cases": [], "assumptions": []}
        elif CASE == "team_dev":
            with open("checkout.txt", encoding="utf-8") as current:
                total = "74" if current.read().strip() == "73" or not os.getenv("FAKE_TEAM_REPAIR") else "73"
            with open("checkout.txt", "w", encoding="utf-8") as target:
                target.write(total + "\n")
            if not os.getenv("FAKE_TEAM_DIRTY"):
                subprocess.run(["git", "add", "--", "checkout.txt"], check=True)
                subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
                                "commit", "-m", "Fix checkout"], check=True, stdout=subprocess.DEVNULL)
            response = "Dev finished."
        else:
            response = 'Fixture summary.\n\n```json\n{"verdict":"pass","rationale":"Fixture verdict (not test evidence)."}\n```'
        update(session_id, response if isinstance(response, str) else json.dumps(response))
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "team_chat":
        gate = os.environ.get("FAKE_ACP_GATE")
        waited = 0.0
        while gate and not os.path.exists(gate) and waited < 30:
            time.sleep(0.02)
            waited += 0.02
        line = ""
        for candidate in reversed(text.splitlines()):
            if candidate.startswith("[owner]") or candidate.startswith("[member]"):
                line = candidate
                break
        response = "%s heard: %s" % (os.environ.get("FAKE_ACP_NAME", "bot"), line)
        mention = os.environ.get("FAKE_ACP_MENTION")
        if mention:
            response += " @" + mention
        pad = os.environ.get("FAKE_ACP_PAD")
        if pad:
            response += "\n" + "x" * int(pad)
        update(session_id, response)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE in ("project_edit", "project_permission"):
        with open("checkout.txt", "w", encoding="utf-8") as target:
            target.write("74\n")
    if CASE == "project_permission":
        ask_agent(session_id, [])
        while True:
            incoming = read_incoming()
            if incoming is None:
                return
            if incoming.get("method") == "session/cancel":
                send({"jsonrpc": "2.0", "id": request_id,
                      "result": {"stopReason": "cancelled"}})
                return
    if CASE in CONFIG_CASES:
        _prompts += 1
        usage = {"sessionUpdate": "usage_update", "used": 15022, "size": 200000}
        if _prompts % 2 == 0:
            usage["cost"] = {"amount": 0.0264, "currency": "USD"}
        session_update(session_id, usage)
        session_update(session_id, usage)
        if text.endswith("change mode"):
            _configs[session_id]["access"] = "default"
            session_update(session_id, {"sessionUpdate": "config_option_update", **config_result(session_id)})
    if CASE == "perm_kinds":
        options = [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
        ]
        for request, kind in enumerate(("read", "switch_mode", None), start=9001):
            tool = {"title": "Permission check"}
            if kind is not None:
                tool["kind"] = kind
            send({"jsonrpc": "2.0", "id": request, "method": "session/request_permission",
                  "params": {"sessionId": session_id, "toolCall": tool, "options": options}})
        answers = {}
        while len(answers) < 3:
            incoming = read_incoming()
            if incoming is None:
                return
            if "method" not in incoming and "id" in incoming:
                answers[incoming["id"]] = incoming.get("result", {}).get("outcome", {}).get("optionId")
        log({"event": "perm_kinds", "answers": [answers[id] for id in sorted(answers)]})
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "hang_prompt":
        return
    if CASE == "gate":
        gate = os.environ.get("FAKE_ACP_GATE")
        waited = 0.0
        while gate and not os.path.exists(gate) and waited < 30:
            time.sleep(0.02)
            waited += 0.02
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "perm":
        ask_agent(session_id, [])
        # Wait for the client's answers, then finish the turn normally.
        seen = set()
        while len(seen) < 2:
            incoming = read_incoming()
            if incoming is None:
                return
            if "method" not in incoming and "id" in incoming:
                seen.add(incoming["id"])
                log({"event": "agent_response", "response": incoming})
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "tool":
        send(
            {
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tool-1",
                        "title": "Read README.md",
                        "kind": "read",
                        "status": "pending",
                    },
                },
            }
        )
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "big_tool":
        send(
            {
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tool-big",
                        "title": "Read a big file",
                        "kind": "read",
                        "content": "x" * (1024 * 1024 + 200),
                    },
                },
            }
        )
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "perm_repeat":
        ask_agent(
            session_id,
            [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
            ],
        )
        while True:
            incoming = read_incoming()
            if incoming is None:
                return
            if "method" not in incoming and incoming.get("id") == 9001:
                log({"event": "agent_response", "response": incoming})
                option = incoming.get("result", {}).get("outcome", {}).get("optionId")
                if option == "deny":
                    send(
                        {
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "result": {"stopReason": "cancelled"},
                        }
                    )
                else:
                    finish_prompt(request_id, session_id, "ok")
                return
    if CASE == "perm_second":
        _prompts += 1
        if _prompts == 1:
            finish_prompt(request_id, session_id, "ok")
            return
        ask_agent(
            session_id,
            [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
            ],
        )
        wait_for_answers(session_id, request_id, params)
        return
    if CASE == "perm_options":
        ask_agent(
            session_id,
            [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
            ],
        )
        wait_for_answers(session_id, request_id, params)
        return
    if CASE == "team_worker_ask_once":
        import subprocess
        marker = os.path.join(
            os.environ.get("GOKO_HOME", ""),
            "ask-once-" + os.environ.get("GOKO_BOT_ID", ""),
        )
        first = not os.path.exists(marker)
        with open(marker, "a", encoding="utf-8") as handle:
            handle.write("1")
        cli = os.environ.get("GOKO_CLI")
        if cli and not os.path.exists(cli):
            candidate = os.path.join(os.path.dirname(os.path.dirname(cli)), "gokoc")
            if os.path.exists(candidate):
                cli = candidate
        if first:
            result = subprocess.run(
                [cli, "team", "ask", "--question", "Which base?", "--options", "main,dev"],
                capture_output=True,
                text=True,
                timeout=30,
            )
        else:
            result = subprocess.run(
                [cli, "team", "done", "--outcome", "succeeded", "--summary", "Answered"],
                capture_output=True,
                text=True,
                timeout=30,
            )
        log({"event": "gokoc", "code": result.returncode,
             "stdout": result.stdout, "stderr": result.stderr})
        update(session_id, "asked" if first else "reported")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "team_lead_chain":
        # A lead that plans FAKE_LEAD_TASKS chained tasks on its first turn and,
        # on every turn, starts a worker (member FAKE_LEAD_WORKER, default Dev)
        # for each ready task, then ends the turn as its prompt tells it to.
        import subprocess
        cli = os.environ.get("GOKO_CLI")
        if cli and not os.path.exists(cli):
            candidate = os.path.join(os.path.dirname(os.path.dirname(cli)), "gokoc")
            if os.path.exists(candidate):
                cli = candidate

        def gokoc(*args):
            result = subprocess.run([cli, "team", *args], capture_output=True,
                                    text=True, timeout=30)
            log({"event": "gokoc", "args": list(args), "code": result.returncode,
                 "stdout": result.stdout, "stderr": result.stderr})
            return result

        listed = gokoc("task", "list")
        if listed.returncode != 0:
            update(session_id, "workers are unavailable")
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            return
        tasks = json.loads(listed.stdout)
        if not tasks:
            count = int(os.environ.get("FAKE_LEAD_TASKS", "3"))
            for n in range(1, count + 1):
                args = ["task", "create", "--title", "Step %d" % n,
                        "--spec", "Write step %d" % n]
                if n > 1:
                    args += ["--depends-on", "T%d" % (n - 1)]
                gokoc(*args)
            tasks = json.loads(gokoc("task", "list").stdout)
        member = os.environ.get("FAKE_LEAD_WORKER", "Dev")
        started = []
        for task in tasks:
            if task.get("status") == "ready":
                if gokoc("worker", "start", "--member", member,
                         "--task", task["id"]).returncode == 0:
                    started.append(task["id"])
        if tasks and all(task.get("status") == "completed" for task in tasks):
            response = "ALL DONE"
        else:
            response = "started %s" % ",".join(started)
        update(session_id, response)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "team_worker_forgets_once":
        # Commits on its first turn but ends it without reporting, as real
        # agents often do; reports `done` only when reminded.
        import subprocess
        if "ended without a report" not in text:
            with open("worker.txt", "w", encoding="utf-8") as handle:
                handle.write("forgot\n")
            subprocess.run(["git", "add", "--", "worker.txt"], check=True)
            subprocess.run(
                ["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
                 "commit", "-m", "worker change"],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            update(session_id, "All finished, the change is committed.")
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            return
        cli = os.environ.get("GOKO_CLI")
        if cli and not os.path.exists(cli):
            candidate = os.path.join(os.path.dirname(os.path.dirname(cli)), "gokoc")
            if os.path.exists(candidate):
                cli = candidate
        result = subprocess.run(
            [cli, "team", "done", "--outcome", "succeeded", "--summary", "Reported when reminded"],
            capture_output=True,
            text=True,
            timeout=30,
        )
        log({"event": "gokoc", "code": result.returncode,
             "stdout": result.stdout, "stderr": result.stderr})
        update(session_id, "reported")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "team_worker_silent":
        update(session_id, "finished without reporting")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "team_worker_done":
        import subprocess
        with open("worker.txt", "w", encoding="utf-8") as handle:
            handle.write("done\n")
        subprocess.run(["git", "add", "--", "worker.txt"], check=True)
        subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
             "commit", "-m", "worker change"],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        cli = os.environ.get("GOKO_CLI")
        if cli and not os.path.exists(cli):
            # An in-process daemon points at its test binary's directory; the
            # workspace build keeps gokoc one level up.
            candidate = os.path.join(os.path.dirname(os.path.dirname(cli)), "gokoc")
            if os.path.exists(candidate):
                cli = candidate
        result = subprocess.run(
            [cli, "team", "done", "--outcome", "succeeded", "--summary", "Worker done"],
            capture_output=True,
            text=True,
            timeout=30,
        )
        log({"event": "gokoc", "code": result.returncode,
             "stdout": result.stdout, "stderr": result.stderr})
        update(session_id, "reported")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        return
    if CASE == "send":
        send_request(text)
        finish_prompt(request_id, session_id, "ok")
        return
    if CASE == "cancel_once":
        _prompts += 1
        if _prompts == 1:
            # Wait for the cancel of the first turn, then report it.
            while True:
                incoming = read_incoming()
                if incoming is None:
                    return
                if incoming.get("method") == "session/cancel":
                    log(
                        {
                            "event": "session_cancel",
                            "sessionId": incoming.get("params", {}).get("sessionId"),
                        }
                    )
                    send(
                        {
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "result": {"stopReason": "cancelled"},
                        }
                    )
                    return
        finish_prompt(request_id, session_id, "ok")
        return
    finish_prompt(request_id, session_id, CASE)


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except ValueError:
            continue
        method = message.get("method")
        request_id = message.get("id")
        if method is None and request_id is not None:
            # A response to one of the agent's own requests.
            log({"event": "agent_response", "response": message})
            continue
        params = message.get("params") or {}
        if method == "initialize":
            if CASE != "no_init":
                initialize(request_id)
        elif method == "session/new":
            new_session(request_id, params)
        elif method == "session/load":
            load_session(request_id, params)
        elif method == "session/set_config_option":
            set_config_option(request_id, params)
        elif method == "session/delete":
            log({"event": "session_delete", "sessionId": params.get("sessionId")})
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "session/prompt":
            prompt(request_id, params)
        elif method == "session/close":
            log({"event": "session_close", "sessionId": params.get("sessionId")})
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "session/cancel":
            log({"event": "session_cancel", "sessionId": params.get("sessionId")})
        noise()


if __name__ == "__main__":
    main()
