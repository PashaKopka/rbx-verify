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
local function purchase(t)
	t:video("buy", function()
		t:expect("balance", 10, 10)
		t:checkpoint("after", "Balance after purchase")
	end)
end
result = run(purchase)
assert(result.status == "passed" and not result.checkpoints[2].available)
result = run(purchase, {
	capture = function(name) assert(name == "after") return "frame" end,
	beginVideo = function() return "token" end,
	endVideo = function(token, discard) assert(token == "token" and not discard) return "clip" end,
})
assert(result.status == "passed" and result.checkpoints[1].mediaId == "frame")
assert(result.checkpoints[2].mediaId == "clip" and result.checkpoints[2].assertions[1].passed)
result = run(function(t)
	t:video("fail", function() t:expect("balance", 1, 2) end)
end, {beginVideo = function() return true end, endVideo = function() return "clip" end})
assert(result.status == "failed" and not result.checkpoints[1].assertions[1].passed)
local taken, discarded = false, false
result = run(function(t)
	t:video("abort", function() taken = true end)
end, {
	cancelled = function() return taken end,
	beginVideo = function() return true end,
	endVideo = function(_, discard) discarded = discard return "clip" end,
})
assert(result.status == "cancelled" and discarded and not result.checkpoints[1].available)
result = run(function(t)
	t:expect("before", true, true)
	t:await("one step", function() return false end, 0.2)
end, {deadline = 1000})
assert(result.status == "timeout" and result.errors[1] == "timeout waiting for one step")
result = run(function(t) t:expect("balance", 1, 2) end, {capture = function(name) return name end})
assert(result.status == "failed" and result.checkpoints[1].mediaId == "failure")
print("Luau harness checks passed")
