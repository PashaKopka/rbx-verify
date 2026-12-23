-- Runs once in an Open Cloud task. `cmd` is decoded JSON and `bundle` holds
-- the scenario and harness. The task loads the place without running its
-- scripts, physics or players, so only the scenario's own code executes.
local http = game:GetService("HttpService")
local log = game:GetService("LogService")
local seen = { universe = game.GameId, place = game.PlaceId, version = game.PlaceVersion }
local function answer(result)
	return http:JSONEncode({ id = cmd.id, seen = seen, result = result })
end
-- A server that reports version 0 does not know it. The host records that.
if seen.universe ~= cmd.universe or seen.place ~= cmd.place
	or (seen.version ~= 0 and seen.version ~= cmd.version) then
	return answer({ status = "mismatch" })
end

local loader, harness = bundle()
local before = #log:GetLogHistory()
local function errors()
	local found = {}
	for index, entry in log:GetLogHistory() do
		if index > before and entry.messageType == Enum.MessageType.MessageError then
			table.insert(found, {
				job = cmd.id, session = cmd.id, scenario = cmd.scenario, context = "cloud",
				message = entry.message,
			})
		end
	end
	return found
end
local result = harness({
	job = cmd.id, session = cmd.id, scenario = cmd.scenario, context = "cloud",
	clock = os.clock, deadline = os.clock() + cmd.timeout, wait = task.wait,
	cancelled = function() return false end, errors = errors, fixture = {},
}, loader)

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
clean(result.assertions)
for _, item in result.checkpoints do clean(item.assertions) end
return answer(result)
