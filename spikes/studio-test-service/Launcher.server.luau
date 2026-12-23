-- Offline prototype. No installed entry point or CLI integration.
local enabled = false
if not enabled then return end
local protocol = require(script.Protocol)
local fixture = game:GetService("ServerScriptService"):FindFirstChild("Fixture")
if not fixture or game:GetService("HttpService").HttpEnabled then return end
local service = game:GetService("StudioTestService")
local http = game:GetService("HttpService")
local busy = false
local toolbar = plugin:CreateToolbar("Isolated STS fixture")
for _, scenario in ipairs({ "pass", "server", "client" }) do
	local button = toolbar:CreateButton(scenario, "Synthetic case", "", scenario)
	button.Click:Connect(function()
		if busy or game.PlaceId ~= 0 or game.GameId ~= 0
			or fixture:GetAttribute("OfflineSTSFixture") ~= true then return end
		busy = true
		local id = http:GenerateGUID(false)
		local result, status = protocol.launch(service, id, scenario)
		busy = false
		print("STS", id, scenario, status, result and result.server, result and result.client)
	end)
end
