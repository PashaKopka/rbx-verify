-- One invocation per required context. The host owns the hard deadline,
-- session identity, error subscription and isolation before game startup.
return function(env, loadScenario)
	local result = {
		job = assert(env.job), session = assert(env.session),
		scenario = assert(env.scenario), context = assert(env.context),
		status = "failed", assertions = {}, checkpoints = {}, errors = {},
	}
	local cleanup = {}
	local t = { fixture = env.fixture, context = env.context, session = env.session }
	local function guard(label)
		if env.cancelled() then
			result.status = "cancelled"
			error("cancelled during " .. label, 0)
		end
		if env.clock() >= env.deadline then
			result.status = "timeout"
			error("timeout waiting for " .. label, 0)
		end
	end
	function t:defer(fn)
		table.insert(cleanup, fn)
	end
	-- One stuck step fails within its own limit, not after the whole scenario.
	function t:await(label, probe, limit)
		local stop = env.clock() + (limit or 20)
		while true do
			guard(label)
			if env.clock() >= stop then
				result.status = "timeout"
				error("timeout waiting for " .. label, 0)
			end
			local value = probe()
			guard(label)
			if value then return value end
			env.wait(math.min(0.05, env.deadline - env.clock()))
		end
	end
	function t:expect(label, actual, expected)
		guard(label)
		local passed = actual == expected
		table.insert(result.assertions, {
			name = label, actual = actual, expected = expected,
			passed = passed, line = debug.info(2, "l"),
		})
		if not passed then error(label .. ": expected " .. tostring(expected) .. ", got " .. tostring(actual), 2) end
	end
	-- Only the host can resolve opaque IDs to private local files.
	local function evidence(kind, name, caption, first, ok, id)
		local available = ok and type(id) == "string" and id ~= ""
		local assertions = {}
		for i = first, #result.assertions do
			table.insert(assertions, result.assertions[i])
		end
		table.insert(result.checkpoints, {
			name = name, kind = kind, caption = caption or name, assertions = assertions,
			available = available, mediaId = if available then id else nil,
			reason = if available then nil else "capture_unavailable",
		})
	end
	local function validate(name)
		guard(name)
		assert(type(name) == "string" and name:match("%S"), "missing checkpoint name")
	end
	function t:checkpoint(name, caption)
		validate(name)
		local ok, id = false, nil
		if env.context == "client" and env.capture then ok, id = pcall(env.capture, name) end
		guard(name)
		evidence("screenshot", name, caption, math.max(1, #result.assertions), ok, id)
	end
	local recording = false
	function t:video(name, action, caption)
		validate(name)
		assert(not recording, "nested video")
		recording = true
		local first = #result.assertions + 1
		local started, token = false, nil
		if env.context == "client" and env.beginVideo and env.endVideo then
			started, token = pcall(env.beginVideo, name)
		end
		local success, err = pcall(function()
			guard(name)
			action()
			guard(name)
		end)
		local ok, id = false, nil
		if started and token then
			local discard = env.cancelled() or env.clock() >= env.deadline
			ok, id = pcall(env.endVideo, token, discard)
			if discard then ok = false end
		end
		recording = false
		evidence("video", name, caption, first, ok, id)
		if not success then error(err, 0) end
		guard(name)
	end
	local function record(ok, err)
		if not ok then table.insert(result.errors, tostring(err)) end
	end
	record(pcall(function()
		guard("setup")
		local spec = loadScenario()
		local run = assert(spec[env.context], "missing required context " .. env.context)
		if spec.setup then spec.setup(t) end
		run(t)
		assert(#result.assertions > 0, "required context made no assertions")
		for _, check in result.assertions do assert(check.passed, check.name) end
		guard("completion")
	end))
	-- Show what the player saw when a step failed, before cleanup changes it.
	if #result.errors > 0 and env.context == "client" and env.capture
		and not env.cancelled() and env.clock() < env.deadline then
		local ok, id = pcall(env.capture, "failure")
		evidence("screenshot", "failure", "When the scenario failed", math.max(1, #result.assertions), ok, id)
	end
	for i = #cleanup, 1, -1 do record(pcall(cleanup[i])) end
	for _, event in env.errors() do
		if event.job == result.job and event.session == result.session
			and event.scenario == result.scenario and event.context == result.context then
			table.insert(result.errors, tostring(event.message))
		end
	end
	if #result.errors == 0 then result.status = "passed" end
	return result
end
