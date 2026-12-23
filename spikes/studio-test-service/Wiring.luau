-- In-memory Studio substitutes only. Execute the actual entry scripts.
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local protocol = require("./Protocol")
local function run(file, env, simulate)
	local source = fs.readFile(file .. ".luau")
	if simulate then
		-- Arm only the in-memory copy, which receives no real engine objects.
		source = source:gsub("local enabled = false", "local enabled = true", 1)
	end
	luau.load(source, { environment = env, injectGlobals = true })()
end

local function signal()
	return { Connect = function(self, callback) self.fire = callback end }
end
local model = { PlaceId = 0, GameId = 0 }
function model:GetService(key) return assert(self[key], key) end
local service = { Parent = model, EditModeActive = true }
local storage = { Parent = model }
local player = {}
local script = { Protocol = protocol, IsDescendantOf = function(_, m) return m == model end }
function script:GetAttribute(key) return key == "OfflineSTSFixture" end
model.ServerScriptService = { FindFirstChild = function() return script end }
local env = {
	game = model, script = script, require = function(m) return m end,
	task = {}, Instance = {}, plugin = {},
}
local server, channel, timer
local count = 0
local buttons = {}
local reports = {}
env.print = function(_, id, scenario, status, s, c)
	reports[id] = { scenario, status, s, c }
end
model.StudioTestService = service
model.ReplicatedStorage = storage
model.Players = { LocalPlayer = player, GetPlayers = function() return { player } end }
model.RunService = {
	IsStudio = function() return true end, IsRunning = function() return true end,
	IsServer = function() return server end, IsClient = function() return not server end,
}
model.HttpService = { GenerateGUID = function()
	count += 1
	return "run-" .. count
end }
function env.plugin:CreateToolbar()
	return { CreateButton = function(_, name)
		buttons[name] = { Click = signal() }
		return buttons[name]
	end }
end
function env.task.delay(seconds, callback)
	assert(seconds == 15)
	timer = callback
end
function env.Instance.new(kind)
	assert(kind == "RemoteEvent")
	channel = { OnServerEvent = signal() }
	function channel:SetAttribute(k, v) self[k] = v end
	function channel:GetAttribute(k) return self[k] end
	function channel:IsA(k) return k == kind end
	function channel:FireServer(...)
		server = true
		self.OnServerEvent.fire(player, ...)
		server = false
	end
	return channel
end
function storage:WaitForChild(name)
	assert(channel.Parent == self and channel.Name == name)
	return channel
end
function service:GetTestArgs() assert(server) return self.args end
function service:EndTest(result)
	assert(server and self.args and not self.result)
	self.result = result
end
function service:ExecutePlayModeAsync(args)
	self.args, self.result = args, nil
	server = true
	model.Players.PlayerRemoving = signal()
	script.Destroying = signal()
	run("Fixture.server", env)
	server = false
	run("Fixture.client", env)
	self.args = nil
	channel.Parent = nil
	timer()
	return self.result
end

run("Launcher.server", env)
assert(next(buttons) == nil)
run("Launcher.server", env, true)
for i, case in ipairs({ "pass", "server", "client", "pass", "pass" }) do
	buttons[case].Click.fire()
	local report = reports["run-" .. i]
	assert(report[1] == case and report[2] == (if case == "pass" then "pass" else "fail"))
	assert(report[3] == (case ~= "server") and report[4] == (case ~= "client"))
end
channel, server = nil, true
run("Fixture.server", env)
assert(channel == nil)
print("PASS disabled launcher, five mocked plugin/server/client cycles, manual Play inert")
