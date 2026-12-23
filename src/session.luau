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

local fixture = {}
if cmd.context == "client" then
	-- Real viewport input at the centre of a visible control.
	function fixture.click(target)
		local node = target
		while node and node:IsA("GuiObject") do
			assert(node.Visible, target.Name .. " is hidden by " .. node.Name)
			node = node.Parent
		end
		local screen = target:FindFirstAncestorOfClass("ScreenGui")
		assert(screen and screen.Enabled, target.Name .. " is not on screen")
		local point = target.AbsolutePosition + target.AbsoluteSize / 2
		-- Bridge input shares the coordinates of AbsolutePosition, below the top bar.
		local size = workspace.CurrentCamera.ViewportSize - game:GetService("GuiService"):GetGuiInset()
		assert(point.X >= 0 and point.X < size.X and point.Y < size.Y and point.Y >= size.Y - workspace.CurrentCamera.ViewportSize.Y,
			target.Name .. " is outside the viewport")
		host("click", { x = math.round(point.X), y = math.round(point.Y) })
	end
	function fixture.key(code)
		host("key", { key = if typeof(code) == "EnumItem" then code.Name else tostring(code) })
	end
end

-- Measure PlayerGui paths in viewport pixels. AbsolutePosition uses the
-- inset-relative input origin, including for screens that ignore the inset.
local function measure(selectors)
	local root = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
	local size = workspace.CurrentCamera.ViewportSize
	local inset = game:GetService("GuiService"):GetGuiInset()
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
	return { viewport = { math.round(size.X), math.round(size.Y) }, controls = controls }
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
		beginVideo = if cmd.video then function(name) return host("begin_video", { name = name }) end else nil,
		endVideo = if cmd.video then function(token, discard)
			return host("end_video", { token = token, discard = discard })
		end else nil,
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
