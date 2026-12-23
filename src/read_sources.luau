local roots, expected = payload[1], payload[2]
local run = game:GetService("RunService")
local editor = game:GetService("ScriptEditorService")
local http = game:GetService("HttpService")
local function checkTarget()
    assert(game.PlaceId == place and run:IsEdit(), "Edit target changed")
end
checkTarget()
local scripts = {}
local function visit(parent, path)
    local names = {}
    for _, child in parent:GetChildren() do
        local key = path .. "/" .. child.Name
        if names[child.Name] or child.Name == "" or string.find(child.Name, "/", 1, true) then
            table.insert(scripts, {path = key, issue = "ambiguous"})
        end
        names[child.Name] = true
        if child:IsA("LuaSourceContainer") then
            local row = {path = key, class = child.ClassName}
            local ok = pcall(function()
                if child:IsA("Script") then
                    row.context = child.RunContext.Name
                end
                local source = editor:GetEditorSource(child)
                if source ~= child.Source then
                    row.issue = "editor_differs_from_source"
                else
                    source = string.gsub(source, "\r\n", "\n")
                    local disk = expected[key]
                    row.matches = source == disk
                    if disk and not row.matches then
                        local line = 1
                        for i = 1, math.min(#source, #disk) do
                            if string.byte(source, i) ~= string.byte(disk, i) then break end
                            if string.byte(source, i) == 10 then line += 1 end
                        end
                        row.line = line
                        row.actual_bytes = #source
                        local function trimEnd(text)
                            local last = #text
                            while last > 0 and string.match(string.sub(text, last, last), "%s") do
                                last -= 1
                            end
                            return string.sub(text, 1, last)
                        end
                        row.trailing_whitespace_only = trimEnd(source) == trimEnd(disk)
                    end
                end
            end)
            if not ok then row.issue = "unreadable" end
            table.insert(scripts, row)
        end
        visit(child, key)
    end
end
for _, root in roots do
    local current = game
    for name in string.gmatch(root, "[^/]+") do
        local found = nil
        for _, child in current:GetChildren() do
            if child.Name == name then
                if found then
                    table.insert(scripts, {path = root, issue = "ambiguous"})
                end
                found = child
            end
        end
        current = found
        if not current then break end
    end
    if current then
        visit(current, root)
    else
        table.insert(scripts, {path = root, issue = "missing_root"})
    end
end
checkTarget()
return http:JSONEncode({place = place, roots = roots, count = #scripts, scripts = scripts})
