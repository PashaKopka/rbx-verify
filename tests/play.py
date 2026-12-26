#!/usr/bin/env python3
"""Fake Studio with one Play slot. Records every call for the ownership checks."""
import base64, json, os, re, struct, sys, time, zlib

CASE = os.environ["CASE"]
SLOT = os.path.join(os.environ["XDG_RUNTIME_DIR"], "fake-play")
OPENING = CASE in ("closed", "start_page", "other_place", "crash_open", "refused", "never", "frozen")
state = {"mode": "Edit", "id": None, "polls": 0, "starts": 0, "context": "", "asked": False, "dropped": 0, "lost": [], "device": "ipad_a16", "pad": False,
         "open": not OPENING}


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


PNG = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 4, 4, 8, 2, 0, 0, 0))
       + chunk(b"IDAT", zlib.compress(bytes(52))) + chunk(b"IEND", b""))


def verdict(context):
    good = not (CASE == "wrong_reward" and context == "client")
    check = {"name": "coins", "expected": 10, "actual": 10 if good else 9, "passed": good}
    points = []
    if context == "client":
        points = [{"name": "after", "kind": "video" if CASE == "clip" else "screenshot", "caption": "After", "assertions": [check],
                   "available": True, "mediaId": "0"}]
        if CASE.startswith("visual"):
            config = state["visual"]["after"]
            assert config["selectors"] == ["Shop/Buy"]
            points[0]["visual"] = {
                "requested_profiles": config["profiles"], "viewport": [4, 4],
                "stable": CASE != "visual_unstable",
                "controls": [] if CASE == "visual_missing" else {
                    "Shop/Buy": {"rect": [0, 0, 3, 3], "visible": True}},
                "device": "default" if CASE == "visual_reset" else state["device"],
            }
    status = "passed" if good else "failed"
    if CASE == "slow":
        status = "timeout"
    if CASE == "noshot":
        for point in points:
            point.update(available=False, mediaId=None)
    layout = json.loads(os.environ.get("LAYOUT") or "null")
    if layout and points:
        profiles = state["visual"]["after"]["profiles"] if state["visual"] else []
        points[0]["visual"] = {**layout, "requested_profiles": profiles}
    return {"status": status, "assertions": [check], "checkpoints": points,
            "errors": [] if status == "passed" else ["coins: expected 10, got 9"], "ignored_errors": 0}


def session(cmd, model):
    op = cmd["op"]
    assert cmd["id"], "every command names its run"
    if op == "start":
        assert model == "Edit"
        assert state["mode"] == "Edit", "started twice"
        if CASE == "busy":
            return {"busy": True}
        state.update(mode="Play", id=cmd["id"], polls=0, asked=False)
        state["starts"] += 1
        if CASE == "shared":
            # Fails if any other job's playtest is still open.
            os.close(os.open(SLOT, os.O_CREAT | os.O_EXCL))
            time.sleep(0.2)
        if CASE == "takeover_start":
            state["id"] = None
        return {}
    if op == "device":
        assert model == "Edit" and state["mode"] == "Edit"
        if cmd["device"] not in ("default", "iphone_16", "ipad_a16", "xbox"):
            return {"unknown": ["iphone_16", "ipad_a16", "xbox"]}
        before, state["device"] = state["device"], cmd["device"]
        return {"previous": {"device": before, "orientation": "LandscapeRight"}}
    if state["mode"] == "Edit":
        raise RuntimeError("DataModel unavailable")
    if state["id"] != cmd["id"]:
        return {"foreign": True}
    if op == "attach":
        return {"isolated": CASE != "leaky", "players": 1}
    if op == "finish":
        assert model == "Server"
        if CASE == "shared":
            os.unlink(SLOT)
        state.update(mode="Edit", id=None)
        return {}
    if op == "run":
        if cmd["device"]:
            assert cmd["device"]["id"] == state["device"]
            assert cmd["device"]["gamepad"] == state["pad"]
        state.update(context=cmd["context"], polls=0, visual=cmd.get("visual"))
        return {"absent": True} if CASE == "client_only" and cmd["context"] == "server" else {}
    assert op == "poll" and cmd["context"] == state["context"]
    state["polls"] += 1
    if CASE == "takeover":
        state["id"] = None
        return {"foreign": True}
    if CASE == "user_stop":
        state.update(mode="Edit", id=None)
        raise RuntimeError("DataModel closed")
    if CASE == "dropout" and state["polls"] == 1:
        state["dropped"] = 3
        raise RuntimeError("Studio is not connected")
    if CASE == "crash":
        os._exit(1)
    if CASE == "hang":
        return {}
    if state["context"] == "client" and not cmd.get("reply"):
        if CASE == "click":
            return {"request": {"op": "click", "n": 1, "x": 5, "y": 6}}
        if CASE == "pad":
            return {"request": {"op": "pad", "n": 1, "key": "Eight", "hold": 100}}
        if CASE == "clip" and state["polls"] == 1:
            return {"request": {"op": "begin_video", "n": 1, "name": "spin"}}
        if CASE in ("shot", "shared", "noshot") or CASE.startswith("visual"):
            return {"request": {"op": "capture", "n": 1, "name": "after"}}
    if CASE == "clip" and state["context"] == "client" and state["polls"] < 8:
        if state["polls"] == 7:
            return {"request": {"op": "end_video", "n": 2}}
        return {}
    return {"result": verdict(state["context"])}


def lose_first(op):
    """The connection dropped after Studio acted, so its first reply never arrives."""
    if CASE == "lost_" + op and op not in state["lost"]:
        state["lost"].append(op)
        raise LookupError


def execute(args):
    code, model = args["code"], args["datamodel_type"]
    found = re.search(r"^local cmd = .*?JSONDecode\(\[(=+)\[(.*?)\]\1\]\)$", code, re.M)
    if not found:
        assert model == "Edit"
        rows = [{"path": "ReplicatedStorage/Shared", "class": "ModuleScript", "line": 1,
                 "matches": CASE not in ("unsynced", "whitespace"),
                 "trailing_whitespace_only": CASE == "whitespace"}]
        return {"place": 42, "roots": ["ReplicatedStorage"], "count": 1, "scripts": rows}
    cmd = json.loads(found[2])
    result = {"ok": True, **session(cmd, model)}
    lose_first(cmd["op"])
    return result


def running():
    return open("pids").read().split() if os.path.exists("pids") else ["100"]


def frozen():
    """A frozen Studio is alive, but the bridge cannot reach it."""
    if CASE != "frozen":
        return False
    try:
        return "State:\tZ" not in open(f"/proc/{open('real').read()}/status").read()
    except FileNotFoundError:
        return False


def call(name, args):
    if frozen():
        raise RuntimeError("No Studio is connected")
    if name == "open_place":
        assert args == {"studio_id": "a", "place_id": 42} and not state["open"]
        if CASE == "refused":
            raise RuntimeError("You do not have access to this place")
        if CASE == "crash_open" and len(running()) == 1 and running()[0] != "202":
            open("pids", "w").close()
            os._exit(1)
        state["open"] = CASE != "never"
        state["asked"] = True
        return "Opened"
    if CASE == "dropout" and state["dropped"]:
        # Studio lost the bridge for a moment. The playtest goes on.
        if name == "list_roblox_studios":
            state["dropped"] -= 1
            return json.dumps({"studios": []})
        raise RuntimeError("Studio is not connected")
    if name == "list_roblox_studios":
        other = [{"id": "b", "placeId": 7, "mode": "Edit", "state": ""}] if CASE == "other_place" else []
        if not state["open"]:
            ready = len(running()) > len(other)
            empty = [{"id": "a", "mode": "Unavailable", "name": "None", "state": ""}]
            if state["asked"]:
                empty = [{"id": "a", "mode": "Edit", "name": "Place1", "state": ""}]
            return json.dumps({"studios": other + (empty if ready else [])})
        mode = "Play" if CASE == "manual" else state["mode"]
        models = "Edit" if mode == "Edit" else "Client, Server"
        lines = f"- Current Studio Mode: {mode}\n- Available DataModels: {models}"
        return json.dumps({"studios": other + [{"id": "a", "placeId": 42, "mode": mode, "state": lines}]})
    if name == "get_studio_state":
        return "- Current Studio Mode: " + state["mode"]
    if name == "execute_luau":
        return json.dumps(execute(args))
    if name == "screen_capture":
        raise RuntimeError("viewport hidden")
    if name == "open_plugin":
        assert args["plugin_id"] == "ControlsEmulator" and state["mode"] == "Edit"
        if args["open"] and CASE == "pad_open":
            state["pad"] = True
            return "Plugin is already open, so nothing was changed"
        state["pad"] = args["open"]
        return "Opened" if args["open"] else "Closed"
    if name == "user_keyboard_input":
        assert [a["action"] for a in args["actions"]] == ["keyDown", "wait", "keyUp", "wait"]
        return "ok"
    assert name == "user_mouse_input", name
    return "ok"


for line in sys.stdin:
    message = json.loads(line)
    with open("calls", "a") as log:
        log.write(line)
    if "id" not in message:
        continue
    params = message["params"]
    if message["method"] == "initialize":
        result = {"protocolVersion": "2025-06-18"}
    elif message["method"] == "tools/list":
        result = {"tools": [{"name": "list_roblox_studios"}, {"name": "get_studio_state"}, {
            "name": "execute_luau",
            "inputSchema": {"properties": {"studio_id": {}, "datamodel_type": {}, "code": {}}}}]}
    elif params["name"] == "screen_capture" and CASE != "noshot":
        result = {"content": [{"type": "image", "data": base64.b64encode(PNG).decode()}]}
    else:
        try:
            result = {"content": [{"type": "text", "text": call(params["name"], params["arguments"])}]}
        except LookupError:
            continue
        except RuntimeError as error:
            result = {"isError": True, "content": [{"type": "text", "text": str(error)}]}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
