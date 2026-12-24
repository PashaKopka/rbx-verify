-- Host-injected driver. One command per call, nothing is saved in the place.
-- `cmd` is decoded JSON and `bundle` exists only for the run command.
-- The run ID in GetTestArgs lives in the Play server that was started with it.
-- Manual Play has no such ID, so no command here can act on it.
local TAG = "rbx-verify/1"
local http = game:GetService("HttpService")
local run = game:GetService("RunService")
local tests = game:GetService("StudioTestService")
local storage = game:GetService("ReplicatedStorage")

local function owned()
	if run:IsEdit() then return false end
	if not run:IsServer() then return storage:GetAttribute("RbxVerifySession") == cmd.id end
	local ok, args = pcall(function() return tests:GetTestArgs() end)
	return ok and type(args) == "table" and args.tag == TAG and args.id == cmd.id
end
local function answer(value)
	value.ok = true
	return http:JSONEncode(value)
end
local function boxParent()
	return if run:IsServer() then game:GetService("ServerStorage") else game:GetService("Players").LocalPlayer
end
local BOX = "RbxVerify_" .. cmd.id

if cmd.op == "start" then
	assert(run:IsEdit() and game.PlaceId == cmd.place, "Edit target changed")
	if tests.EditModeActive ~= true then return answer({ busy = true }) end
	local failure
	task.spawn(function()
		local ok, err = pcall(function()
			return tests:ExecutePlayModeAsync({ tag = TAG, id = cmd.id })
		end)
		if not ok then failure = tostring(err) end
	end)
	task.wait(0.2)
	return answer({ error = failure })
end

-- Choose the simulated device in Edit, so the game already starts on it.
local function simulator() return game:GetService("StudioDeviceSimulatorService") end
local function mobile(id)
	if id == "default" then return false end
	local form = simulator():GetDeviceInfoAsync(id).DeviceForm
	return form == Enum.DeviceForm.Phone or form == Enum.DeviceForm.Tablet
end
if cmd.op == "device" then
	assert(run:IsEdit() and game.PlaceId == cmd.place, "Edit target changed")
	local devices = simulator()
	local known = devices:GetDeviceListAsync()
	if cmd.device ~= "default" and not table.find(known, cmd.device) then
		return answer({ unknown = known })
	end
	local before = devices:GetDeviceAsync()
	local previous = {
		device = before,
		orientation = if mobile(before) then devices:GetOrientationAsync().Name else nil,
	}
	devices:SetDeviceAsync(cmd.device)
	if cmd.orientation and mobile(cmd.device) then
		devices:SetOrientationAsync(Enum.ScreenOrientation[cmd.orientation])
	end
	return answer({ previous = previous })
end

if not owned() then return answer({ foreign = true }) end

if cmd.op == "attach" then
	local server = game:GetService("ServerScriptService")
	if storage:GetAttribute("RbxVerifySession") ~= cmd.id then
		storage:SetAttribute("RbxVerifySession", cmd.id)
		-- Ends an abandoned session. The timer dies with this server.
		task.delay(cmd.limit, function()
			if owned() then tests:EndTest({ tag = TAG, id = cmd.id, expired = true }) end
		end)
	end
	return answer({
		isolated = server:GetAttribute("RbxVerifyIsolated") == cmd.id,
		players = #game:GetService("Players"):GetPlayers(),
	})
elseif cmd.op == "finish" then
	tests:EndTest({ tag = TAG, id = cmd.id })
	return answer({})
elseif cmd.op == "poll" then
	local box = boxParent():FindFirstChild(BOX .. cmd.context)
	if not box then return answer({ lost = true }) end
	if cmd.reply then box:SetAttribute("Reply", http:JSONEncode(cmd.reply)) end
	local request = box:GetAttribute("Request")
	local result = box:GetAttribute("Result")
	return answer({
		request = if request then http:JSONDecode(request) else nil,
		result = if result then http:JSONDecode(result) else nil,
	})
end

assert(cmd.op == "run", "unknown command")
-- The first reply can be lost with the connection. Never run a scenario twice.
if boxParent():FindFirstChild(BOX .. cmd.context) then return answer({}) end
local loader, harness = bundle()
local spec = loader()
if not spec[cmd.context] then return answer({ absent = true }) end
local box = Instance.new("Configuration")
box.Name = BOX .. cmd.context
box.Parent = boxParent()

local deadline = os.clock() + cmd.timeout
local count = 0
local function host(op, data)
	count += 1
	local number = count
	data.op, data.n = op, number
	box:SetAttribute("Request", http:JSONEncode(data))
	while true do
		local raw = box:GetAttribute("Reply")
		local reply = raw and http:JSONDecode(raw)
		if reply and reply.n == number then
			if reply.error then error(op .. ": " .. reply.error, 0) end
			return reply.value
		end
		if os.clock() >= deadline then error("timeout waiting for host " .. op, 0) end
		task.wait(0.03)
	end
end

local device = cmd.context == "client" and cmd.device
local simulated = device and device.id ~= "default"
local form = if simulated then simulator():GetDeviceInfoAsync(device.id).DeviceForm.Name else nil
local touch = form == "Phone" or form == "Tablet"
if simulated then
	-- One game pixel per screenshot pixel.
	simulator():SetScalingModeAsync(Enum.DeviceSimulatorScalingMode.ActualResolution)
end

local fixture = { device = device and device.name, form = form }
if cmd.context == "client" then
	local input = game:GetService("UserInputService")
	-- The centre of a control the player can see.
	local function centre(target)
		local node = target
		while node and node:IsA("GuiObject") do
			assert(node.Visible, target.Name .. " is hidden by " .. node.Name)
			node = node.Parent
		end
		local screen = target:FindFirstAncestorOfClass("ScreenGui")
		assert(screen, target.Name .. " is no longer in the UI. The game may have rebuilt it, so look it up again")
		assert(screen.Enabled, target.Name .. " is not on screen")
		local point = target.AbsolutePosition + target.AbsoluteSize / 2
		-- Bridge input shares the coordinates of AbsolutePosition, below the top bar.
		local size = workspace.CurrentCamera.ViewportSize - game:GetService("GuiService"):GetGuiInset()
		assert(point.X >= 0 and point.X < size.X and point.Y < size.Y and point.Y >= size.Y - workspace.CurrentCamera.ViewportSize.Y,
			target.Name .. " is outside the viewport")
		return point
	end
	local finger
	local function send(state, point)
		if not finger then
			finger = input:CreateVirtualInput()
			finger.ScreenInsets = Enum.ScreenInsets.CoreUISafeInsets
		end
		finger:SendTouch(1, state, point)
	end
	-- Hold a finger on a control and optionally drag it by a pixel offset.
	function fixture.drag(target, offset, seconds)
		assert(touch, "touch needs --device phone or tablet")
		local from = centre(target)
		local length = math.clamp(seconds or 0.3, 0.05, 10)
		send(Enum.UserInputState.Begin, from)
		local ok, err = pcall(function()
			local start = os.clock()
			repeat
				task.wait()
				send(Enum.UserInputState.Change, from + offset * math.min(1, (os.clock() - start) / length))
			until os.clock() - start >= length
		end)
		send(Enum.UserInputState.End, from + offset)
		if not ok then error(err, 0) end
	end
	function fixture.tap(target, seconds)
		assert(touch, "touch needs --device phone or tablet")
		local point = centre(target)
		send(Enum.UserInputState.Begin, point)
		task.wait(math.clamp(seconds or 0.08, 0.05, 10))
		send(Enum.UserInputState.End, point)
	end
	-- What a player does to press a control: a finger on phones, a mouse elsewhere.
	function fixture.click(target)
		if touch then return fixture.tap(target) end
		assert(form ~= "Console", "a console has no mouse. Use t.fixture.button and t.fixture.stick")
		local point = centre(target)
		host("click", { x = math.round(point.X), y = math.round(point.Y) })
	end
	-- Studio turns mapped keys into gamepad input. Trust only what the game received.
	local function gamepad(key, code, seconds)
		assert(device and device.gamepad, "a gamepad needs --device controller or console")
		local seen = false
		local function check(event)
			if event.UserInputType == Enum.UserInputType.Gamepad1 and event.KeyCode == code then seen = true end
		end
		local links = { input.InputBegan:Connect(check), input.InputChanged:Connect(check) }
		local hold = math.round(math.clamp(seconds or 0.1, 0.05, 4) * 1000)
		local ok, err
		-- Studio can drop a press while the game is busy. Press again only if nothing arrived.
		for _ = 1, 2 do
			ok, err = pcall(host, "pad", { key = key, hold = hold })
			local stop = os.clock() + 1
			while ok and not seen and os.clock() < stop do task.wait() end
			if seen or not ok then break end
		end
		for _, link in links do link:Disconnect() end
		if not ok then error(err, 0) end
		assert(seen, code.Name .. " never reached the game. Reset the mappings in Studio's Controller Emulator")
	end
	local BUTTONS = {
		ButtonY = "Seven", ButtonX = "Eight", ButtonA = "Nine", ButtonB = "Zero",
		DPadUp = "One", DPadLeft = "Two", DPadDown = "Three", DPadRight = "Four",
		ButtonL2 = "E", ButtonL1 = "R", ButtonR2 = "P", ButtonR1 = "O",
		ButtonL3 = "F", ButtonR3 = "H", ButtonSelect = "Q",
	}
	function fixture.button(code, seconds)
		local name = if typeof(code) == "EnumItem" then code.Name else tostring(code)
		gamepad(assert(BUTTONS[name], "unsupported gamepad button " .. name), Enum.KeyCode[name], seconds)
	end
	local STICKS = {
		left = { up = "W", left = "A", down = "S", right = "D", code = "Thumbstick1" },
		right = { up = "I", left = "J", down = "K", right = "L", code = "Thumbstick2" },
	}
	function fixture.stick(side, direction, seconds)
		local stick = assert(STICKS[side], "expected the left or right stick")
		assert(direction ~= "code" and stick[direction], "expected up, down, left or right")
		gamepad(stick[direction], Enum.KeyCode[stick.code], seconds)
	end
	function fixture.key(code)
		assert(not (device and device.gamepad), "keys act as gamepad buttons here. Use t.fixture.button")
		host("key", { key = if typeof(code) == "EnumItem" then code.Name else tostring(code) })
	end
end

-- Measure PlayerGui paths in viewport pixels. AbsolutePosition uses the
-- inset-relative input origin, including for screens that ignore the inset.
local function measure(selectors)
	local root = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
	local size = workspace.CurrentCamera.ViewportSize
	local inset = game:GetService("GuiService"):GetGuiInset()
	if simulated then
		-- Screenshots include the notch, which ViewportSize leaves out.
		local area = game:GetService("GuiService"):GetInsetArea(Enum.ScreenInsets.None)
		size, inset = Vector2.new(area.Width, area.Height), -area.Min
	end
	local function rect(node)
		local pos, extent = node.AbsolutePosition, node.AbsoluteSize
		return { math.round(pos.X + inset.X), math.round(pos.Y + inset.Y),
			math.round(extent.X), math.round(extent.Y) }
	end
	local controls = {}
	for _, path in selectors do
		local target = root
		for _, name in string.split(path, "/") do
			if not target then break end
			local match
			for _, child in target:GetChildren() do
				if child.Name == name then
					assert(not match, "ambiguous visual selector " .. path)
					match = child
				end
			end
			target = match
		end
		if not target or not target:IsA("GuiObject") then continue end
		local visible, screen, clips = true, false, {}
		local node = target
		while node and node ~= root do
			if node:IsA("ScreenGui") then
				screen = true
				visible = visible and node.Enabled
			elseif node:IsA("GuiObject") then
				visible = visible and node.Visible
				if node:IsA("CanvasGroup") and node.GroupTransparency >= 1 then visible = false end
				if node ~= target and node.ClipsDescendants then table.insert(clips, rect(node)) end
			end
			node = node.Parent
		end
		controls[path] = { rect = rect(target), visible = visible and screen, clips = clips }
	end
	return {
		viewport = { math.round(size.X), math.round(size.Y) }, controls = controls,
		device = if simulated then simulator():GetDeviceAsync() else nil,
	}
end

local observations = {}
local function capture(name)
	local rule = cmd.visual and cmd.visual[name]
	if not rule then return host("capture", { name = name }) end
	local function snapshot() return measure(rule.selectors) end
	local function sample()
		local previous = snapshot()
		for _ = 1, 8 do
			if os.clock() >= deadline then break end
			task.wait(0.04)
			local current = snapshot()
			if http:JSONEncode(current) == http:JSONEncode(previous) then return current, true end
			previous = current
		end
		return previous, false
	end
	local ok, before, stable = pcall(sample)
	local id = host("capture", { name = name })
	local afterOk, after = pcall(snapshot)
	local observed = if ok then before else {}
	observed.stable = ok and stable and afterOk and http:JSONEncode(before) == http:JSONEncode(after)
	observed.requested_profiles = rule.profiles
	observations[id] = observed
	return id
end

-- Show the host where the viewport sits in Studio's window. The colour is gone
-- before the recording starts. A device larger than the window is scaled down.
-- That can move the viewport by a pixel and make a game rebuild its UI, so
-- devices that fit are left alone.
local scaled = false
local function beginVideo(name)
	local screen = Instance.new("ScreenGui")
	screen.Name = "RbxVerifyMark"
	screen.ScreenInsets = Enum.ScreenInsets.None
	screen.DisplayOrder = 2147483647
	local frame = Instance.new("Frame")
	frame.Size = UDim2.fromScale(1, 1)
	frame.BorderSizePixel = 0
	frame.BackgroundColor3 = Color3.new(1, 0, 1)
	frame.Parent = screen
	screen.Parent = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
	task.wait(0.1)
	pcall(function()
		local area = simulated and game:GetService("GuiService"):GetInsetArea(Enum.ScreenInsets.None)
		local whole = host("locate", { size = if area then { area.Width, area.Height } else nil })
		if simulated and not whole then
			scaled = true
			simulator():SetScalingModeAsync(Enum.DeviceSimulatorScalingMode.FitToWindow)
			task.wait(0.2)
			host("locate", {})
		end
	end)
	screen:Destroy()
	task.wait(0.1)
	return host("begin_video", { name = name })
end
local function endVideo(token, discard)
	local ok, id = pcall(host, "end_video", { token = token, discard = discard })
	if scaled then
		scaled = false
		simulator():SetScalingModeAsync(Enum.DeviceSimulatorScalingMode.ActualResolution)
		task.wait(0.1)
	end
	if not ok then error(id, 0) end
	return id
end

local log = game:GetService("LogService")
local since = os.time() - math.ceil(time()) - 1
local ignored = 0
local function errors()
	local found, seen = {}, {}
	for _, entry in log:GetLogHistory() do
		if entry.messageType ~= Enum.MessageType.MessageError or entry.timestamp < since or seen[entry.message] then
			continue
		end
		seen[entry.message] = true
		local skip = false
		for _, text in cmd.ignore do
			if string.find(entry.message, text, 1, true) then skip = true end
		end
		if skip then
			ignored += 1
		else
			table.insert(found, {
				job = cmd.job, session = cmd.id, scenario = cmd.scenario, context = cmd.context,
				message = entry.message,
			})
		end
	end
	return found
end

local function plain(value)
	local kind = type(value)
	if kind == "string" or kind == "boolean" or kind == "nil" then return value end
	if kind == "number" and value == value and math.abs(value) ~= math.huge then return value end
	return tostring(value)
end
local function clean(assertions)
	for _, item in assertions do
		item.actual, item.expected = plain(item.actual), plain(item.expected)
	end
end

task.spawn(function()
	local ok, result = pcall(harness, {
		job = cmd.job, session = cmd.id, scenario = cmd.scenario, context = cmd.context,
		clock = os.clock, deadline = deadline, wait = task.wait, fixture = fixture,
		cancelled = function() return box.Parent == nil end, errors = errors,
		capture = if cmd.screenshots then capture else nil,
		beginVideo = if cmd.video then beginVideo else nil,
		endVideo = if cmd.video then endVideo else nil,
	}, function() return spec end)
	if not ok then
		result = { status = "failed", assertions = {}, checkpoints = {}, errors = { tostring(result) } }
	end
	clean(result.assertions)
	for _, item in result.checkpoints do
		clean(item.assertions)
		if item.kind == "screenshot" then item.visual = observations[item.mediaId] end
	end
	result.ignored_errors = ignored
	box:SetAttribute("Result", http:JSONEncode(result))
end)
return answer({})
