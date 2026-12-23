-- The real driver and harness against an in-memory Play server and client.
-- Run with Lune from the repository root.
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local serde = require("@lune/serde")
local task = require("@lune/task")

local driver = fs.readFile("src/session.luau")
local harness = fs.readFile("src/harness.luau")

local function node(name)
	local self = { Name = name, attributes = {}, children = {} }
	function self:GetAttribute(key) return self.attributes[key] end
	function self:SetAttribute(key, value) self.attributes[key] = value end
	function self:FindFirstChild(key) return self.children[key] end
	return self
end

local function world(args)
	local w = { ended = nil, timers = {}, log = {}, editActive = true, started = nil }
	local storage, player = node("ReplicatedStorage"), node("Player")
	local server, private = node("ServerScriptService"), node("ServerStorage")
	w.storage, w.server = storage, server
	local gui, screen, panel, button = node("PlayerGui"), node("Shop"), node("Panel"), node("Buy")
	function player:FindFirstChildOfClass() return gui end
	function gui:GetChildren() return { screen } end
	function screen:GetChildren() return { panel } end
	function panel:GetChildren() return { button } end
	function screen:IsA(class) return class == "ScreenGui" end
	screen.Enabled, screen.Parent = true, gui
	panel.Parent, button.Parent = screen, panel
	for _, item in { panel, button } do
		function item:IsA(class) return class == "GuiObject" end
		item.Visible = true
		item.AbsolutePosition = { X = 0, Y = 4 }
		item.AbsoluteSize = { X = 20, Y = 10 }
	end
	panel.ClipsDescendants, panel.Visible = true, false
	w.button = button
	w.tests = {
		EditModeActive = true,
		GetTestArgs = function() return args end,
		EndTest = function(_, value) w.ended = value end,
		ExecutePlayModeAsync = function(_, value) w.started = value end,
	}
	function w.call(side, cmd, scenario)
		local services = {
			HttpService = {
				JSONEncode = function(_, v) return serde.encode("json", v) end,
				JSONDecode = function(_, v) return serde.decode("json", v) end,
			},
			RunService = {
				IsEdit = function() return side == "edit" end,
				IsServer = function() return side ~= "client" end,
			},
			GuiService = { GetGuiInset = function() return { X = 0, Y = 36 } end },
			StudioTestService = w.tests, ReplicatedStorage = storage,
			ServerScriptService = server, ServerStorage = private,
			Players = { LocalPlayer = player, GetPlayers = function() return { player } end },
			LogService = { GetLogHistory = function() return w.log end },
		}
		local env = {
			workspace = { CurrentCamera = { ViewportSize = { X = 400, Y = 300 } } },
			game = { PlaceId = 42, GetService = function(_, name) return assert(services[name], name) end },
			Enum = { MessageType = { MessageError = "error" } },
			Instance = { new = function()
				return setmetatable({}, {
					__index = node(""),
					__newindex = function(self, key, value)
						rawset(self, key, value)
						if key == "Parent" then value.children[self.Name] = self end
					end,
				})
			end },
			task = {
				spawn = task.spawn, wait = task.wait,
				delay = function(_, fn) table.insert(w.timers, fn) end,
			},
			time = function() return 0 end,
		}
		local source = "local function scenario() " .. (scenario or "") .. "\nend\nlocal function harness()\n"
			.. harness .. "\nend\nlocal function bundle() return scenario, harness() end\n"
			.. "local cmd = game:GetService('HttpService'):JSONDecode([==[" .. serde.encode("json", cmd) .. "]==])\n"
			.. driver
		return serde.decode("json", luau.load(source, { environment = env, debugName = "driver" })())
	end
	return w
end

local function cmd(op, extra)
	local value = { op = op, id = "run-1", job = "job", scenario = "shop", place = 42, limit = 60,
		timeout = 0.4, ignore = { "known noise" } }
	for key, item in extra or {} do value[key] = item end
	return value
end
local ours = { tag = "rbx-verify/1", id = "run-1" }

-- Manual Play has no arguments and another job has another ID. Neither can be ended.
for _, args in { false, { tag = "rbx-verify/1", id = "run-2" }, { tag = "other", id = "run-1" } } do
	local w = world(args or nil)
	for _, op in { "attach", "run", "poll", "finish" } do
		assert(w.call("server", cmd(op, { context = "server" })).foreign, op)
		assert(w.call("client", cmd(op, { context = "client" })).foreign, op)
	end
	assert(not w.ended and #w.timers == 0 and next(w.storage.attributes) == nil)
end

-- A busy Studio is never started.
local w = world(ours)
w.tests.EditModeActive = false
assert(w.call("edit", cmd("start")).busy and not w.started)
w.tests.EditModeActive = true
assert(w.call("edit", cmd("start")).ok and w.started.id == "run-1")
assert(not pcall(w.call, "edit", cmd("start", { place = 7 })))

-- One watchdog per session. It ends this session only.
assert(w.call("server", cmd("attach")).isolated == false)
w.server:SetAttribute("RbxVerifyIsolated", "run-1")
assert(w.call("server", cmd("attach")).isolated == true and #w.timers == 1)
w.timers[1]()
assert(w.ended.expired and w.ended.id == "run-1")
w.tests.GetTestArgs = function() return nil end
w.ended = nil
w.timers[1]()
assert(not w.ended, "a stale watchdog must not end a replacement")

local function finish(world_, side, answer)
	local done = answer and answer.n or 0
	for _ = 1, 60 do
		local state = world_.call(side, cmd("poll", { context = side, reply = answer }))
		answer = nil
		if state.result then return state.result end
		if state.request and state.request.n > done then return nil, state.request end
		task.wait(0.02)
	end
	error("no result")
end
local function start(scenario, side, extra)
	local fresh = world(ours)
	fresh.call("server", cmd("attach"))
	extra = extra or {}
	extra.context = side
	if extra.log then fresh.log, extra.log = extra.log, nil end
	return fresh, fresh.call(side, cmd("run", extra), scenario)
end

w = start("return { server = function(t)\n t:expect('coins', 10, 10) end }", "server")
local result = finish(w, "server")
assert(result.status == "passed" and result.assertions[1].line == 2)
w = start("return { server = function(t) t:expect('coins', 9, 10) end }", "server")
assert(finish(w, "server").status == "failed")
w = start("return { server = function(t) t:await('never', function() return false end) end }", "server")
assert(finish(w, "server").status == "timeout")
local _, reply = start("return { client = function() end }", "server")
assert(reply.absent)

-- Errors count from this session's start. Declared noise is counted, not hidden.
local pass = "return { server = function(t) t:expect('ok', true, true) end }"
local now = os.time()
w = start(pass, "server", { log = {
	{ messageType = "error", timestamp = now - 500, message = "old run" },
	{ messageType = "error", timestamp = now, message = "known noise 1" },
	{ messageType = "warning", timestamp = now, message = "careful" },
} })
result = finish(w, "server")
assert(result.status == "passed" and result.ignored_errors == 1)
w = start(pass, "server", { log = { { messageType = "error", timestamp = now, message = "boom" } } })
result = finish(w, "server")
assert(result.status == "failed" and result.errors[1] == "boom")

-- The host asks again when a reply is lost. The scenario still runs once.
local counted = "return { server = function(t) game:GetService('ReplicatedStorage'):SetAttribute('Runs', "
	.. "(game:GetService('ReplicatedStorage'):GetAttribute('Runs') or 0) + 1) t:expect('ok', 1, 1) end }"
w = start(counted, "server")
assert(w.call("server", cmd("run", { context = "server" }), counted).ok)
assert(finish(w, "server").status == "passed" and w.storage:GetAttribute("Runs") == 1)

-- Host requests wait for the matching reply.
w = start("return { client = function(t) t:expect('ok', 1, 1) t:checkpoint('after') end }", "client",
	{ screenshots = true, timeout = 5 })
local _, request = finish(w, "client")
assert(request.op == "capture" and request.name == "after")
result = finish(w, "client", { n = request.n, value = "0" })
assert(result.checkpoints[1].available and result.checkpoints[1].mediaId == "0")
-- Each media ID carries the layout seen on both sides of the host call.
local path = "Shop/Panel/Buy"
for _, moving in { false, true } do
	w = start("return { client = function(t) t:expect('ok', 1, 1) t:checkpoint('after') end }", "client",
		{ screenshots = true, timeout = 5, visual = { after = { selectors = { path }, profiles = { "desktop" } } } })
	local _, shot = finish(w, "client")
	if moving then w.button.AbsolutePosition.X = 1 end
	result = finish(w, "client", { n = shot.n, value = "0" })
	local observation = result.checkpoints[1].visual
	assert(observation.stable == not moving and observation.viewport[1] == 400)
	local button = observation.controls[path]
	assert(not button.visible and button.rect[2] == 40 and button.clips[1][3] == 20)
end
print("Studio session checks passed")
