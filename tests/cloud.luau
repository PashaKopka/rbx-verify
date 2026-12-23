-- The real cloud driver and harness against an in-memory game.
-- Run with Lune from the repository root.
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local serde = require("@lune/serde")

local driver = fs.readFile("src/cloud.luau")
local harness = fs.readFile("src/harness.luau")

local function run(scenario, options)
	options = options or {}
	local now, history = 0, { { message = "old", messageType = "error" } }
	local services = {
		HttpService = { JSONEncode = function(_, v) return serde.encode("json", v) end },
		LogService = { GetLogHistory = function() return table.clone(history) end },
	}
	local game = {
		GameId = options.universe or 7, PlaceId = options.place or 42, PlaceVersion = options.version or 5,
		GetService = function(_, name) return assert(services[name], name) end,
	}
	local chunk = "local function scenario() " .. scenario .. "\nend\nlocal function harness()\n" .. harness
		.. "\nend\nlocal function bundle() return scenario, harness() end\n" .. driver
	local env = {
		cmd = { id = "job", scenario = "rules", timeout = 1, universe = 7, place = 42, version = 5 },
		game = game, Enum = { MessageType = { MessageError = "error" } },
		os = { clock = function() return now end },
		task = { wait = function(dt) now += dt end },
		log = function(text) table.insert(history, { message = text, messageType = "error" }) end,
	}
	local answer = serde.decode("json", luau.load(luau.compile(chunk), { environment = env })())
	assert(answer.id == "job")
	return answer.result, answer.seen
end
local function cloud(body) return "return { cloud = function(t) " .. body .. " end }" end

local result, seen = run(cloud("t:expect('sum', 2, 2) t:checkpoint('done')"))
assert(result.status == "passed" and result.context == "cloud" and result.assertions[1].line == 1)
assert(not result.checkpoints[1].available, "headless runs have no pictures")
assert(seen.universe == 7 and seen.place == 42 and seen.version == 5)

result = run(cloud("t:expect('table', {}, 1)"))
assert(result.status == "failed" and type(result.assertions[1].actual) == "string")
assert(run(cloud("")).status == "failed", "no assertion")
assert(run("return { server = function() end }").status == "failed", "no cloud function")
assert(run("error('broken')").status == "failed")
assert(run(cloud("t:await('never', function() end)")).status == "timeout")

-- Only errors logged during the scenario count.
result = run(cloud("t:expect('ok', 1, 1) log('boom')"))
assert(result.status == "failed" and #result.errors == 1 and result.errors[1] == "boom")

-- A wrong target is reported before any scenario code runs.
for _, options in { { universe = 8 }, { place = 43 }, { version = 6 } } do
	assert(run("error('must not run')", options).status == "mismatch")
end
assert(run(cloud("t:expect('ok', 1, 1)"), { version = 0 }).status == "passed")
print("Cloud driver checks passed")
