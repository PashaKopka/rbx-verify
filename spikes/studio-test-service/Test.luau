local protocol = require("./Protocol")
local calls = 0
local active = nil
local now = 0
local service = { EditModeActive = true }
local scenarioHook
function service:GetTestArgs()
	return active.args
end
function service:EndTest(result)
	calls += 1
	active.result = result
end
function service:ExecutePlayModeAsync(args)
	assert(not active, "manual Play won the start race")
	local model = { args = args }
	active = model
	local receive, abandon = protocol.bind(self, args, function()
		return active == model
	end, args.case ~= "server", now + 15, function() return now end)
	scenarioHook(model, receive, abandon)
	if active ~= model then return nil end
	active = nil
	return model.result
end

local seen = {}
scenarioHook = function(model, receive)
	local args = model.args
	assert(not seen[args.id])
	seen[args.id] = true
	assert(not receive("old", true))
	assert(not receive(args.id, "bad"))
	assert(receive(args.id, args.case ~= "client"))
	assert(not receive(args.id, true))
end
for n, scenario in ipairs({ "pass", "server", "client", "pass", "pass" }) do
	local result, status = protocol.launch(service, tostring(n), scenario)
	assert(result.server == (scenario ~= "server"))
	assert(result.client == (scenario ~= "client"))
	assert(status == (if scenario == "pass" then "pass" else "fail"))
	assert(calls == n)
end
print("PASS five simulated cycles, scoped replies, independent failure flags, duplicate rejection")

active = {}
service.EditModeActive = false
assert(select(2, protocol.launch(service, "busy", "pass")) == "blocked")
service.EditModeActive = true
assert(select(2, protocol.launch(service, "race", "pass")) == "interrupted")
assert(not protocol.valid(service:GetTestArgs()))
active = nil
for _, event in ipairs({ "timeout", "cancel", "disconnect", "crash", "same-id", "manual" }) do
	local replacement = {}
	scenarioHook = function(model, receive, abandon)
		local id = model.args.id
		if event == "timeout" then
			now += 15 -- delayed timer has not run yet
			assert(not receive(id, true))
		elseif event == "cancel" or event == "disconnect" then
			abandon()
			assert(not receive(id, true))
		end
		if event == "same-id" then replacement.args = table.clone(model.args) end
		active = replacement
		if event ~= "crash" then assert(not receive(id, true)) end
		abandon() -- stale watchdog
		assert(not receive(id, true))
	end
	assert(select(2, protocol.launch(service, event, "pass")) == "interrupted")
	assert(active == replacement and not replacement.result and calls == 5)
	active = nil
end
print("PASS busy, start race, late timeout, cancellation, disconnect, lost runner, replacement")
for _, invalid in ipairs({ "wrong-id", "wrong-case", "missing-client" }) do
	scenarioHook = function(model)
		local result = table.clone(model.args)
		result.server = true
		result.client = true
		if invalid == "wrong-id" then result.id = "other" end
		if invalid == "wrong-case" then result.case = "client" end
		if invalid == "missing-client" then result.client = nil end
		model.result = result
	end
	assert(select(2, protocol.launch(service, invalid, "pass")) == "invalid result")
end
print("PASS stale and malformed results")

-- Both hypothetical engines agree at call time. Only one is safe at dispatch.
-- This models the missing guarantee, not an observed Roblox bug.
for _, pinned in ipairs({ true, false }) do
	local dispatch
	local engine = setmetatable({}, { __index = service })
	function engine:EndTest()
		local origin = active
		dispatch = function()
			local target = if pinned then origin else active
			target.ended = true
		end
	end
	scenarioHook = function(model, receive)
		assert(receive(model.args.id, true))
	end
	protocol.launch(engine, "async", "pass")
	active = {}
	dispatch()
	assert((active.ended == true) == not pinned)
	active = nil
end
print("NO-GO asynchronous dispatch needs engine-level session binding")
