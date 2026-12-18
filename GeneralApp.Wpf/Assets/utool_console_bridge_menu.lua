-- UTool Bridge Version: 2026.07.27.01
local BRIDGE_DIR = "utool_bridge"
local COMMAND_FILE = BRIDGE_DIR .. "/command_menu.txt"
local RESULT_FILE = BRIDGE_DIR .. "/result_menu.json"
local STATUS_FILE = BRIDGE_DIR .. "/status_menu.json"
local AUTOMATION_OUTPUT_FILE = BRIDGE_DIR .. "/automation_output.txt"
local AUTOMATION_READY_FILE = BRIDGE_DIR .. "/automation_capture_ready.txt"
local CHAT_OUTPUT_FILE = BRIDGE_DIR .. "/chat_output.txt"
local lastCommandId = 0
local automationCapture = nil

local function writeBridgeStatus(state, detail)
    file.CreateDir(BRIDGE_DIR)
    file.Write(
        STATUS_FILE,
        util.TableToJSON({
            version = "2026.07.17.01",
            realm = "menu",
            state = state,
            detail = detail or "",
            timestamp = os.time()
        }, true)
    )
end

local function writeBridgeResult(commandId, ok, message, detail)
    file.CreateDir(BRIDGE_DIR)
    file.Write(
        RESULT_FILE,
        util.TableToJSON({
            version = "2026.07.17.01",
            realm = "menu",
            id = tonumber(commandId or 0) or 0,
            ok = ok and true or false,
            message = message or "",
            detail = detail or "",
            timestamp = os.time()
        }, true)
    )
end

local function readCommand()
    if not file.Exists(COMMAND_FILE, "DATA") then
        return nil
    end

    if file.Size(COMMAND_FILE, "DATA") <= 0 then
        return nil
    end

    local raw = file.Read(COMMAND_FILE, "DATA")
    file.Delete(COMMAND_FILE)
    if not isstring(raw) then
        return nil
    end

    local payload = util.JSONToTable(raw)
    if not istable(payload) then
        return nil
    end

    local commandId = tonumber(payload.id or 0) or 0
    if commandId <= lastCommandId then
        return nil
    end

    local command = payload.command
    if not isstring(command) then
        return nil
    end

    command = string.Trim(command)
    if command == "" then
        return nil
    end

    lastCommandId = commandId
    payload.command = command
    return payload
end

local function captureAutomationText(value)
    if not isstring(value) then return end
    local text = string.Trim(string.gsub(value, "<.->", ""))
    if text == "" then return end
    if string.find(text, "Информация о", 1, true) then automationCapture = {} end
    if not automationCapture then return end
    table.insert(automationCapture, text)
    if string.find(text, "Привилегия:", 1, true) then
        file.CreateDir(BRIDGE_DIR)
        file.Append(AUTOMATION_OUTPUT_FILE, table.concat(automationCapture, "\n") .. "\n---UTOOL-INFO-END---\n")
        automationCapture = nil
    end
end

local function wrapCapturePanel(panel)
    if not IsValid(panel) or panel.UToolCaptureWrapped then return panel end
    panel.UToolCaptureWrapped = true
    local function wrapMethod(methodName, originalMethod)
        panel[methodName] = function(self, value, ...)
            captureAutomationText(tostring(value or ""))
            return originalMethod(self, value, ...)
        end
    end
    for _, methodName in ipairs({"AppendText", "SetText", "SetValue", "AddText"}) do
        local originalMethod = panel[methodName]
        if isfunction(originalMethod) then wrapMethod(methodName, originalMethod) end
    end
    return panel
end

if vgui and isfunction(vgui.Create) then
    local originalVguiCreate = vgui.Create
    vgui.Create = function(className, ...)
        return wrapCapturePanel(originalVguiCreate(className, ...))
    end
end

local function scanCapturePanels(panel)
    if not IsValid(panel) then return end
    wrapCapturePanel(panel)
    if isfunction(panel.GetChildren) then
        for _, child in ipairs(panel:GetChildren() or {}) do scanCapturePanels(child) end
    end
end

timer.Create("UToolCapturePanelScan", 1, 0, function()
    if vgui and isfunction(vgui.GetWorldPanel) then scanCapturePanels(vgui.GetWorldPanel()) end
end)

local wrappedChatAddText = nil
local function installChatCapture()
    if not chat or not isfunction(chat.AddText) or chat.AddText == wrappedChatAddText then return end
    local downstreamChatAddText = chat.AddText
    wrappedChatAddText = function(...)
        local chatParts = {}
        for _, value in ipairs({...}) do
            captureAutomationText(value)
            if isstring(value) and string.Trim(value) ~= "" then table.insert(chatParts, string.Trim(value)) end
        end
        if #chatParts > 0 then
            file.CreateDir(BRIDGE_DIR)
            file.Append(CHAT_OUTPUT_FILE, table.concat(chatParts, " ") .. "\n")
        end
        return downstreamChatAddText(...)
    end
    chat.AddText = wrappedChatAddText
end

installChatCapture()
timer.Create("UToolMenuChatCaptureGuard", 2, 0, installChatCapture)

file.CreateDir(BRIDGE_DIR)
file.Write(AUTOMATION_READY_FILE, "richtext-menu-v1")

local function runBridgeCommand(payload)
    if not istable(payload) then
        return
    end

    local commandId = tonumber(payload.id or 0) or 0
    local command = payload.command
    if not isstring(command) or command == "" then
        writeBridgeResult(commandId, false, "Пустая команда.", "command is empty")
        writeBridgeStatus("error", "command is empty")
        return
    end

    if not RunConsoleCommand then
        writeBridgeResult(commandId, false, "RunConsoleCommand недоступен в menu realm.", "RunConsoleCommand unavailable")
        writeBridgeStatus("error", "RunConsoleCommand unavailable")
        return
    end

    local args = string.Explode(" ", command)
    local name = table.remove(args, 1)
    if not isstring(name) or name == "" or string.len(name) <= 1 then
        writeBridgeResult(commandId, false, "Некорректная команда.", "invalid command")
        writeBridgeStatus("error", "invalid command")
        return
    end

    writeBridgeResult(commandId, true, "Команда передана в консоль меню.", "menu console dispatched")
    pcall(RunConsoleCommand, name, unpack(args))
    writeBridgeStatus("ready", "menu console dispatched")
end

writeBridgeStatus("ready", "menu bridge loaded")

hook.Add("Think", "UToolConsoleBridgeMenuPoll", function()
    local payload = readCommand()
    if not payload then
        return
    end

    runBridgeCommand(payload)
end)
