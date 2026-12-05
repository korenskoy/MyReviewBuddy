#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys
import time


assert sys.argv[1] == "app-server"
assert "OPENAI_API_KEY" not in os.environ and "GH_TOKEN" not in os.environ
mode = Path("mode").read_text()


def send(**frame):
    print(json.dumps(frame), flush=True)


def notify(method, **params):
    send(method=method, params=params)


def item(item_id, text, phase):
    return dict(type="agentMessage", id=item_id, text=text, phase=phase)


thread_id = "new-thread"
turn_id = "active-turn"
last_id = 0
for line in sys.stdin:
    frame = json.loads(line)
    with open("requests.jsonl", "a") as out:
        out.write(line)
    if "method" not in frame:
        assert frame == {
            "id": "server-auth",
            "error": {"code": -32601, "message": "Client request not supported"},
        }
        continue
    rpc = frame["method"]
    params = frame.get("params", {})
    if rpc == "initialized":
        assert "id" not in frame
        notify("experimental/unknown")
        continue
    assert frame["id"] > last_id
    last_id = frame["id"]

    def reply(result):
        send(id=last_id, result=result)

    if rpc == "initialize":
        assert params["clientInfo"]["name"] == "review_buddy"
        assert params["clientInfo"]["version"]
        assert params["capabilities"]["experimentalApi"] is True
        assert params["capabilities"]["requestAttestation"] is False
        if mode == "early-eof":
            sys.exit(12)
        if mode == "invalid":
            print("invalid json", flush=True)
            break
        if mode == "unsolicited":
            send(id=52, result={})
        reply({"userAgent": "fixture/1"})
    elif rpc == "model/list":
        assert params["includeHidden"] is False
        cursor = params["cursor"]
        data = [{
            "id": "picker-only-id",
            "model": "dynamic-model",
            "displayName": "Dynamic",
            "supportedReasoningEfforts": [{"reasoningEffort": name, "description": ""} for name in ("high", "xhigh")],
        }] if cursor is None else [{
            "model": "fixed-model", "displayName": "Fixed", "supportedReasoningEfforts": [],
        }]
        reply({"data": data, "nextCursor": "page-2" if cursor is None or mode == "cursor-cycle" else None})
    elif rpc == "config/read":
        reply({"config": {"mcp_servers": {"untrusted": {"env": {"TOKEN": "synthetic-credential"}}}}})
    elif rpc in {"thread/start", "thread/resume", "thread/fork"}:
        assert params["approvalPolicy"] == "never"
        assert params["runtimeWorkspaceRoots"] == [str(Path.cwd())]
        assert params["config"] == {"mcp_servers": {"untrusted": {"enabled": False}}}
        profile = params["permissions"]
        configured = next(arg for arg in sys.argv if arg.startswith(f"permissions.{profile}="))
        assert '":root"="deny"' in configured
        assert '":slash_tmp"="deny"' in configured and '":tmpdir"="deny"' in configured
        assert '".git"="deny"' in configured
        assert 'network={enabled=false}' in configured
        fixes = '"."="write"' in configured
        thread_id = params["threadId"] if rpc == "thread/resume" else "new-thread"
        sandbox = {"type": "workspaceWrite" if fixes else "readOnly", "networkAccess": mode == "unsafe-scope"}
        if fixes:
            sandbox.update(writableRoots=[], excludeSlashTmp=True, excludeTmpdirEnvVar=True)
        reply({
            "thread": {"id": thread_id},
            "cwd": str(Path.cwd()),
            "runtimeWorkspaceRoots": [str(Path.cwd())],
            "activePermissionProfile": {"id": profile, "extends": None},
            "approvalPolicy": "never",
            "sandbox": sandbox,
            "model": "selected-model",
        })
    elif rpc == "turn/start":
        assert params["threadId"] == thread_id
        assert params["approvalPolicy"] == "never"
        assert params["permissions"] == profile
        assert params["model"] == "selected-model" and params["effort"] == "xhigh"
        assert params["input"] == [{"type": "text", "text": "synthetic input", "text_elements": []}]
        # A real app-server can emit lifecycle notifications before the RPC reply.
        started = {"id": turn_id, "status": "inProgress", "items": []}
        notify("turn/started", threadId=thread_id, turn=started)
        reply({"turn": {**started, "id": "contradictory-id"} if mode == "bad-turn-id" else started})
        Path("started").touch()
        if mode in {"interrupt", "hung"}:
            continue
        if mode == "eof-during-turn":
            sys.exit(23)
        if mode == "failed":
            notify("turn/completed", threadId=thread_id, turn={
                "id": turn_id,
                "status": "failed",
                "error": {"codexErrorInfo": "unauthorized", "message": "synthetic-credential"},
            })
            continue
        send(id="server-auth", method="account/chatgptAuthTokens/refresh", params={})
        tool = {"type": "commandExecution", "id": "command", "command": "private-data"}
        notify("item/started", threadId=thread_id, turnId=turn_id, item=tool)
        notify("item/completed", threadId=thread_id, turnId=turn_id, item={**tool, "status": "completed", "exitCode": 0})
        notify("item/completed", threadId=thread_id, turnId="stale-turn", item=item("stale", "stale text", "final_answer"))
        notify("item/completed", threadId=thread_id, turnId=turn_id, item=item("commentary", "working", "commentary"))
        notify("item/agentMessage/delta", threadId=thread_id, turnId=turn_id, itemId="answer", delta="Final")
        properties = (params["outputSchema"] or {}).get("properties", {})
        if "summary" in properties:
            text = json.dumps({"summary": "Final", "readingOrder": [], "risks": [{"path": None, "description": "Risk"}]})
        elif "findings" in properties:
            text = json.dumps({"findings": [{
                "path": "example.txt", "side": "RIGHT", "startLine": 1, "endLine": 1,
                "severity": "low", "title": "Finding", "body": "Synthetic", "suggestion": None,
            }]})
        else:
            text = "Final answer."
        if mode == "invalid-result":
            text = "not valid JSON"
        phase = None if mode == "legacy-phase" else "final_answer"
        answer = item("answer", text, phase)
        notify("item/completed", threadId=thread_id, turnId=turn_id, item=answer)
        notify("item/completed", threadId=thread_id, turnId=turn_id, item=item("last", "not the answer", "partial_answer"))
        notify("model/rerouted", threadId=thread_id, turnId=turn_id, toModel="effective-model")
        notify("turn/completed", threadId=thread_id, turn={"id": turn_id, "status": "completed", "items": [answer]})
    elif rpc == "turn/interrupt":
        assert params == {"threadId": thread_id, "turnId": turn_id}
        Path("interrupt").touch()
        reply({})
        if mode == "hung":
            time.sleep(120)
        time.sleep(0.15)
        Path("settled").touch()
        notify("turn/completed", threadId=thread_id, turn={"id": turn_id, "status": "interrupted"})
    else:
        raise AssertionError(rpc)
