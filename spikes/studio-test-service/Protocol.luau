-- Shared by the plugin and the synthetic fixture. No Studio globals here.
local Protocol = {}
local tag = "rbx-verify/offline-v1"

function Protocol.valid(args)
	return type(args) == "table" and args.tag == tag
		and type(args.id) == "string" and #args.id > 0
		and (args.case == "pass" or args.case == "server" or args.case == "client")
end

function Protocol.launch(service, id, scenario)
	local args = { tag = tag, id = id, case = scenario }
	if not Protocol.valid(args) or service.EditModeActive ~= true then
		return nil, "blocked"
	end
	local ok, result = pcall(function()
		return service:ExecutePlayModeAsync(args)
	end)
	if not ok or result == nil then
		return nil, "interrupted"
	end
	if not Protocol.valid(result) or result.id ~= id or result.case ~= scenario
		or type(result.server) ~= "boolean" or type(result.client) ~= "boolean" then
		return nil, "invalid result"
	end
	return result, if result.server and result.client then "pass" else "fail"
end

-- Constructed only inside the server VM. No external lookup by run ID.
function Protocol.bind(service, args, attached, serverPassed, deadline, clock)
	assert(Protocol.valid(args))
	local id, scenario = args.id, args.case
	local open = true
	local function abandon()
		open = false
	end
	local function receive(replyId, clientPassed)
		if not open or replyId ~= id or type(clientPassed) ~= "boolean" then
			return false
		end
		-- Consume before touching the engine. A failed operation is never retried.
		open = false
		if clock() >= deadline or not attached() then return false end
		local current = service:GetTestArgs()
		if not Protocol.valid(current) or current.id ~= id or current.case ~= scenario
			or not attached() or clock() >= deadline then return false end
		service:EndTest({
			tag = tag, id = id, case = scenario,
			server = serverPassed, client = clientPassed,
		})
		return true
	end
	return receive, abandon
end

return Protocol
