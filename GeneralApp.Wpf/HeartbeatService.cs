using System;
using System.Collections.Generic;
using System.IO;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace GeneralApp.Wpf;

/// <summary>
/// Читает heartbeat-файлы, которые подключаемый модуль пишет в
/// %LocalAppData%/UTool/bridge/heartbeat_&lt;pid&gt;.json, и возвращает честный статус
/// выполнения Lua (в отличие от «LoadLibrary OK», который ничего не гарантирует).
/// </summary>
public sealed class HeartbeatService
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNameCaseInsensitive = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };

    /// <summary>
    /// Читает heartbeat для процесса. Возвращает null, если файла нет
    /// (модуль ещё не успел загрузиться или ещё не писал статус).
    /// </summary>
    public static HeartbeatStatus? Read(int pid)
    {
        var path = InjectorService.HeartbeatPath(pid);
        if (!File.Exists(path)) return null;
        try
        {
            var json = File.ReadAllText(path, System.Text.Encoding.UTF8);
            return JsonSerializer.Deserialize<HeartbeatStatus>(json, JsonOptions);
        }
        catch
        {
            return null;
        }
    }

    /// <summary>
    /// Классифицирует статус в человекочитаемое состояние для UI/логов.
    /// </summary>
    public static string Classify(HeartbeatStatus? hb, DateTime injectedAt)
    {
        if (hb is null)
        {
            // Модуль загрузился, но heartbeat ещё не написан — либо слишком рано,
            // либо поток ещё не стартовал. Ждём до 10 сек, потом считаем провалом.
            var age = DateTime.UtcNow - injectedAt;
            return age.TotalSeconds < 10 ? "waiting_for_status" : "no_heartbeat";
        }

        return hb.Stage switch
        {
            "ready" => "lua_ready",
            "failed" => $"lua_failed: {hb.Error}",
            "no_api" => "lua_api_not_found",
            "no_state" => "lua_state_unavailable",
            "loading" => $"lua_load_failed: {hb.Error}",
            "calling" => $"lua_call_failed: {hb.Error}",
            "attached" or "resolving" => "lua_in_progress",
            _ => hb.Stage
        };
    }
}

public sealed class HeartbeatStatus
{
    public int Pid { get; set; }
    public string Stage { get; set; } = "";
    public bool Ok { get; set; }
    public string? Method { get; set; }
    public string? Error { get; set; }
    public long LoadResult { get; set; }
    public long PcallResult { get; set; }
    public string? UpdatedAt { get; set; }
}
