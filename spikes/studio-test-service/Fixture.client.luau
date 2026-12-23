local run = game:GetService("RunService")
if not run:IsStudio() or not run:IsClient() or game.PlaceId ~= 0 or game.GameId ~= 0 then return end
-- Client GetTestArgs is unreliable. Use only this test server's ephemeral channel.
local channel = game:GetService("ReplicatedStorage"):WaitForChild("OfflineSTSReply", 10)
if not channel or not channel:IsA("RemoteEvent") then return end
local passed = pcall(function()
	assert(run:IsClient() and not run:IsServer())
	assert(game:GetService("Players").LocalPlayer)
	assert(channel:GetAttribute("PlantFailure") == false, "planted client failure")
end)
channel:FireServer(channel:GetAttribute("RunId"), passed)
