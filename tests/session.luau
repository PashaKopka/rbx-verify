-- The real driver and harness against an in-memory Play server and client.
-- Run with Lune from the repository root.
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local serde = require("@lune/serde")
local task = require("@lune/task")
local roblox = require("@lune/roblox")
local Vector2, Enum = roblox.Vector2, roblox.Enum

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
	w.button, w.panel = button, panel
	function button:FindFirstAncestorOfClass() return screen end
	-- A device simulator, and a gamepad that hears the keys the host sends.
	w.sim = { device = "ipad", orientation = Enum.ScreenOrientation.Portrait }
	local forms = { iphone = "Phone", ipad = "Tablet", xbox = "Console" }
	local simulator = {
		GetDeviceListAsync = function() return { "iphone", "ipad", "xbox" } end,
		GetDeviceInfoAsync = function(_, id) return { DeviceForm = Enum.DeviceForm[forms[id]] } end,
		GetDeviceAsync = function() return w.sim.device end,
		SetDeviceAsync = function(_, id) w.sim.device = id end,
		GetOrientationAsync = function() return w.sim.orientation end,
		SetOrientationAsync = function(_, value) w.sim.orientation = value end,
		SetScalingModeAsync = function(_, mode) w.sim.mode = mode.Name end,
	}
	local listeners = {}
	local signal = { Connect = function(_, fn)
		listeners[fn] = true
		return { Disconnect = function() listeners[fn] = nil end }
	end }
	function w.press(code)
		for fn in listeners do fn({ UserInputType = Enum.UserInputType.Gamepad1, KeyCode = code }) end
	end
	w.touches = {}
	local input = {
		InputBegan = signal, InputChanged = signal,
		CreateVirtualInput = function()
			return { SendTouch = function(_, _, state, point) table.insert(w.touches, { state.Name, point }) end }
		end,
	}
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
			UserInputService = input, StudioDeviceSimulatorService = simulator,
			GuiService = {
				GetGuiInset = function() return if w.vectors then Vector2.new(0, 36) else { X = 0, Y = 36 } end,
				-- A 40 pixel notch on the left.
				GetInsetArea = function() return { Min = Vector2.new(-40, -36), Width = 480, Height = 300 } end,
			},
			StudioTestService = w.tests, ReplicatedStorage = storage,
			ServerScriptService = server, ServerStorage = private,
			Players = { LocalPlayer = player, GetPlayers = function() return { player } end },
			LogService = { GetLogHistory = function() return w.log end },
		}
		local env = {
			workspace = { CurrentCamera = { ViewportSize = if w.vectors then Vector2.new(400, 300) else { X = 400, Y = 300 } } },
			typeof = roblox.typeof or typeof, Vector2 = Vector2,
			game = { PlaceId = 42, GetService = function(_, name) return assert(services[name], name) end },
			Enum = setmetatable({ MessageType = { MessageError = "error" } }, { __index = function(_, k) return Enum[k] end }),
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
	for _ = 1, 90 do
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

-- The device is set in Edit only, and its predecessor is handed back.
w = world(ours)
local set = w.call("edit", cmd("device", { device = "iphone", orientation = "LandscapeRight" }))
assert(set.previous.device == "ipad" and set.previous.orientation == "Portrait")
assert(w.sim.device == "iphone" and w.sim.orientation == Enum.ScreenOrientation.LandscapeRight)
assert(#w.call("edit", cmd("device", { device = "nokia" })).unknown == 3 and w.sim.device == "iphone")
assert(not pcall(w.call, "client", cmd("device", { device = "ipad" })))

local PRESS = "local b = game:GetService('Players').LocalPlayer:FindFirstChildOfClass('PlayerGui')"
	.. ":GetChildren()[1]:GetChildren()[1]:GetChildren()[1]\n"
local function on(device, body, extra)
	local fresh = world(ours)
	fresh.vectors = true
	fresh.panel.Visible = true
	fresh.button.AbsolutePosition, fresh.button.AbsoluteSize = Vector2.new(0, 4), Vector2.new(20, 10)
	fresh.sim.device = device.id
	fresh.call("server", cmd("attach"))
	local options = { context = "client", timeout = 5, device = device }
	for key, value in extra or {} do options[key] = value end
	fresh.call("client", cmd("run", options), "return { client = function(t) " .. PRESS .. body .. " t:expect('ok', 1, 1) end }")
	return fresh
end
local phone = { name = "phone", id = "iphone", gamepad = false }
local pad = { name = "controller", id = "default", gamepad = true }

-- click is a finger on a phone. The same scenario needs no change.
w = on(phone, "t.fixture.click(b)")
assert(finish(w, "client").status == "passed")
assert(#w.touches == 2 and w.touches[1][1] == "Begin" and w.touches[2][1] == "End")
assert(w.touches[1][2] == Vector2.new(10, 9) and w.sim.mode == "ActualResolution")
w = on(phone, "t.fixture.drag(b, Vector2.new(30, 0), 0.05)")
assert(finish(w, "client").status == "passed")
assert(w.touches[#w.touches][1] == "End" and w.touches[#w.touches][2] == Vector2.new(40, 9))

-- Layouts are measured in screenshot pixels, notch included.
w = on(phone, "t:checkpoint('after')", { screenshots = true,
	visual = { after = { selectors = { path }, profiles = { "phone" } } } })
_, request = finish(w, "client")
result = finish(w, "client", { n = request.n, value = "0" })
local seen = result.checkpoints[1].visual
assert(seen.device == "iphone" and seen.viewport[1] == 480 and seen.controls[path].rect[1] == 40)

-- Gamepad input counts only when the game received that button.
for _, received in { true, false } do
	w = on(pad, "t.fixture.button(Enum.KeyCode.ButtonX)")
	_, request = finish(w, "client")
	assert(request.op == "pad" and request.key == "Eight" and request.hold == 100)
	w.press(if received then Enum.KeyCode.ButtonX else Enum.KeyCode.ButtonA)
	local again
	result, again = finish(w, "client", { n = request.n, value = true })
	assert((again ~= nil) == not received, "pressed again only when nothing arrived")
	if again then result = finish(w, "client", { n = again.n, value = true }) end
	assert(result.status == if received then "passed" else "failed")
end
w = on(pad, "t.fixture.stick('left', 'up', 9)")
_, request = finish(w, "client")
assert(request.key == "W" and request.hold == 4000)
for body, device in {
	["t.fixture.button('ButtonX')"] = phone, ["t.fixture.key('E')"] = pad, ["t.fixture.tap(b)"] = pad,
	["t.fixture.click(b)"] = { name = "console", id = "xbox", gamepad = true },
} do
	assert(finish(on(device, body), "client").status == "failed", body)
end
print("Studio session checks passed")
