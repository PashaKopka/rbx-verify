local harness = require("../src/harness")
local function run(fn, options)
	local now = 0
	local env = {
		job = "j", session = "s", scenario = "example", context = "client",
		clock = function() return now end, deadline = 0.1,
		wait = function(dt) now += dt end,
		cancelled = function() return false end, errors = function() return {} end,
	}
	for key, value in options or {} do env[key] = value end
	return harness(env, function() return { client = fn } end)
end
local function pass(t)
	t:expect("ready", true, true)
	t:checkpoint("lobby")
end
local function event(session)
	return {job = "j", session = session, scenario = "example", context = "client", message = "boom"}
end
local result = run(pass, {
	errors = function() return {event("prior")} end,
	capture = function() error("unavailable") end,
})
assert(result.status == "passed" and not result.checkpoints[1].available)
assert(run(pass, {errors = function() return {event("s")} end}).status == "failed")
assert(run(pass, {cancelled = function() return true end}).status == "cancelled")
assert(run(function() end).status == "failed")
local order = ""
result = run(function(t)
	t:defer(function() order ..= "a" end)
	t:defer(function() order ..= "b" error("cleanup") end)
	t:await("lobby", function() return false end)
end)
assert(result.status == "timeout" and #result.errors == 2 and order == "ba")
result = run(function(t) t:expect("balance", 10, 20) end)
assert(result.status == "failed" and result.assertions[1].actual == 10)
local cancelled, cleaned = false, false
result = run(function(t)
	t:defer(function() cleaned = true end)
	cancelled = true
	t:await("player", function() return false end)
end, {cancelled = function() return cancelled end})
assert(result.status == "cancelled" and cleaned)
result = run(function(t)
	t:defer(function() error("cleanup failed") end)
	pass(t)
end)
assert(result.status == "failed" and #result.errors == 1)
print("Luau harness checks passed")
