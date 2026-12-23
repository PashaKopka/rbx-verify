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
	function t:await(label, probe)
		while true do
			guard(label)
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
	function t:checkpoint(name)
		guard(name)
		assert(type(name) == "string" and name:match("%S"), "missing checkpoint name")
		local ok, path = pcall(env.capture or function() return nil end, name)
		local available = ok and type(path) == "string" and path ~= ""
		table.insert(result.checkpoints, {
			name = name, available = available, path = if available then path else nil,
		})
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
