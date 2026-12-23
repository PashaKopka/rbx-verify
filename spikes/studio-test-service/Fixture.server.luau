local run = game:GetService("RunService")
if not run:IsStudio() or not run:IsServer() or game.PlaceId ~= 0 or game.GameId ~= 0
	or script:GetAttribute("OfflineSTSFixture") ~= true then return end
local model = game
local service = model:GetService("StudioTestService")
local protocol = require(script.Protocol)
local args = service:GetTestArgs()
if not protocol.valid(args) then return end

local players = model:GetService("Players")
local storage = model:GetService("ReplicatedStorage")
local channel = Instance.new("RemoteEvent")
channel.Name = "OfflineSTSReply"
channel:SetAttribute("RunId", args.id)
channel:SetAttribute("PlantFailure", args.case == "client")
local function attached()
	return game == model and service.Parent == model and run:IsServer() and run:IsRunning()
		and script:IsDescendantOf(model) and channel.Parent == storage
		and storage.Parent == model and model:GetService("StudioTestService") == service
end

local passed = pcall(function()
	assert(run:IsServer() and not run:IsClient())
	assert(args.case ~= "server", "planted server failure")
end)
local receive, abandon = protocol.bind(service, args, attached, passed, os.clock() + 15, os.clock)
task.delay(15, abandon)
players.PlayerRemoving:Connect(abandon)
script.Destroying:Connect(abandon)
channel.OnServerEvent:Connect(function(player, id, clientPassed)
	local roster = players:GetPlayers()
	if #roster == 1 and roster[1] == player then
		receive(id, clientPassed)
	end
end)
channel.Parent = storage
