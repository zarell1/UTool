-- UTool Bridge Version: 2026.07.27.01
local moduleLoaded, moduleError = pcall(require, "utool")
if not moduleLoaded then
    ErrorNoHalt("UTool: " .. tostring(moduleError) .. "\n")
end
local BRIDGE_DIR = "utool_bridge"
local COMMAND_FILE = BRIDGE_DIR .. "/command_client.txt"
local RESULT_FILE = BRIDGE_DIR .. "/result_client.json"
local STATUS_FILE = BRIDGE_DIR .. "/status_client.json"
local AUTOMATION_OUTPUT_FILE = BRIDGE_DIR .. "/automation_output.txt"
local CHAT_OUTPUT_FILE = BRIDGE_DIR .. "/chat_output.txt"
local lastCommandId = 0
local automationCapture = nil
local recentChatMessages = {}
local activeNetworkChat = false

local function normalizedChatText(value)
    local text = string.Trim(tostring(value or ""))
    text = string.gsub(text, "^:%s*", "")
    return string.lower(text)
end

local function chatMessageBody(value)
    local text = normalizedChatText(value)
    local separator = string.find(text, ":", 1, true)
    if separator then return normalizedChatText(string.sub(text, separator + 1)) end
    return text
end

local function appendChatLine(value)
    local text = string.Trim(tostring(value or ""))
    if text == "" then return end
    local key = normalizedChatText(text)
    local body = chatMessageBody(text)
    if (recentChatMessages[key] or 0) > CurTime() then return end
    recentChatMessages[key] = CurTime() + 1.5
    recentChatMessages[body] = CurTime() + 1.5
    file.CreateDir(BRIDGE_DIR)
    file.Append(CHAT_OUTPUT_FILE, text .. "\n")
end

local function writeBridgeStatus(state, detail)
    file.CreateDir(BRIDGE_DIR)
    file.Write(
        STATUS_FILE,
        util.TableToJSON({
            version = "2026.07.27.01",
            realm = "client",
            state = state,
            detail = detail or "",
                module_error = moduleLoaded and "" or tostring(moduleError),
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
            realm = "client",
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
        writeBridgeResult(commandId, false, "RunConsoleCommand недоступен в client realm.", "RunConsoleCommand unavailable")
        writeBridgeStatus("error", "RunConsoleCommand unavailable")
        return
    end

    local args = string.Explode(" ", command)
    local name = table.remove(args, 1)
    if not isstring(name) or name == "" then
        writeBridgeResult(commandId, false, "Пустая команда.", "command is empty")
        writeBridgeStatus("error", "command is empty")
        return
    end

    RunConsoleCommand(name, unpack(args))
    writeBridgeResult(commandId, true, "Команда передана в клиентскую консоль.", "client console dispatched")
    writeBridgeStatus("ready", "client console dispatched")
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

local originalVguiCreate = vgui and vgui.Create
if originalVguiCreate then
    vgui.Create = function(className, ...)
        local panel = originalVguiCreate(className, ...)
        if IsValid(panel) and string.lower(tostring(className)) == "richtext" and isfunction(panel.AppendText) then
            local originalAppendText = panel.AppendText
            panel.AppendText = function(self, value, ...)
                local text = tostring(value or "")
                captureAutomationText(text)
                self.UToolPendingChatText = (self.UToolPendingChatText or "") .. text
                if not self.UToolChatFlushPending then
                    self.UToolChatFlushPending = true
                    timer.Simple(0, function()
                        if not IsValid(self) then return end
                        self.UToolChatFlushPending = false
                        local pending = string.Trim(self.UToolPendingChatText or "")
                        self.UToolPendingChatText = ""
                        if pending ~= "" and not string.find(pending, "Информация о", 1, true) then appendChatLine(pending) end
                    end)
                end
                return originalAppendText(self, value, ...)
            end
        end
        return panel
    end
end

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
            local rendered = table.concat(chatParts, " ")
            appendChatLine(rendered)
        end
        return downstreamChatAddText(...)
    end
    chat.AddText = wrappedChatAddText
end

local wrappedNetworkReceivers = {}
local knownChatChannels = {
    "chat_Local",
    "chat_LocalOOC",
    "chat_Phone",
    "chat_Whisper",
    "chat_Yell",
    "chat_Me",
    "chat_Ad",
    "chat_Radio",
    "chat_Broadcast",
    "chat_Group",
    "chat_OOC",
    "chat_PM",
    "chat_Org"
}

local function installNetworkChatCapture()
    if not net or not istable(net.Receivers) then return end

    for _, channel in ipairs(knownChatChannels) do
        local key = string.lower(channel)
        local receiver = net.Receivers[key]
        if isfunction(receiver) and receiver ~= wrappedNetworkReceivers[key] then
            local downstreamReceiver = receiver
            local wrappedReceiver = function(...)
                activeNetworkChat = true
                local ok, result = pcall(downstreamReceiver, ...)
                activeNetworkChat = false
                if not ok then error(result, 0) end
                return result
            end
            wrappedNetworkReceivers[key] = wrappedReceiver
            net.Receivers[key] = wrappedReceiver
        end
    end
end

installChatCapture()
installNetworkChatCapture()
timer.Create("UToolChatCaptureGuard", 2, 0, function()
    installChatCapture()
    installNetworkChatCapture()
end)

hook.Add("OnPlayerChat", "UToolChatCapture", function(player, text, teamChat, isDead)
    if activeNetworkChat then return end
    if not isstring(text) or string.Trim(text) == "" then return end
    local name = IsValid(player) and player:Nick() or "Unknown"
    local prefix = teamChat and "[TEAM] " or ""
    if isDead then prefix = "[DEAD] " .. prefix end
    appendChatLine(prefix .. name .. ": " .. string.Trim(text))
end)

hook.Add("ChatText", "UToolSystemChatCapture", function(_, _, text, messageType)
    if not isstring(text) or string.Trim(text) == "" then return end
    appendChatLine("[" .. tostring(messageType or "system") .. "] " .. string.Trim(text))
end)

writeBridgeStatus("ready", "client bridge loaded")

hook.Add("ShutDown", "UToolConsoleBridgeShutdown", function()
    writeBridgeStatus("offline", "client shutdown")
end)

hook.Add("Think", "UToolConsoleBridgePoll", function()
    local payload = readCommand()
    if not payload then
        return
    end

    runBridgeCommand(payload)
end)
