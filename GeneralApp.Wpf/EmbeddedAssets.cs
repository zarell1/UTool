using System;
using System.Collections.Concurrent;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;

namespace GeneralApp.Wpf;

internal static class EmbeddedAssets
{
    private const string ResourcePrefix = "GeneralApp.Wpf.Assets.";
    private static readonly ConcurrentDictionary<string, byte[]> Cache = new(StringComparer.Ordinal);
    private static readonly Lazy<string[]> ResourceNames = new(() =>
        Assembly.GetExecutingAssembly().GetManifestResourceNames());
    private static readonly string[] RequiredAssets =
    [
        "app.html",
        "utool_console_bridge.lua",
        "utool_console_bridge_menu.lua",
        "bridge_injector.dll",
        "bridge_injector_x86.dll",
        "injector_helper_x86.exe"
    ];

    public static string ReadText(string name) => Encoding.UTF8.GetString(Read(name));

    public static void ValidateRequired()
    {
        foreach (var name in RequiredAssets)
        {
            if (Read(name).Length == 0)
                throw new InvalidDataException($"Встроенный ресурс UTool пуст: {name}");
        }
    }

    public static byte[] Read(string name) => Cache.GetOrAdd(name, ReadCore);

    private static byte[] ReadCore(string name)
    {
        var assembly = Assembly.GetExecutingAssembly();
        var expectedName = ResourcePrefix + name;
        var resourceName = ResourceNames.Value
            .FirstOrDefault(candidate => string.Equals(candidate, expectedName, StringComparison.Ordinal))
            ?? ResourceNames.Value
                .FirstOrDefault(candidate => candidate.EndsWith("." + name, StringComparison.Ordinal));

        using var source = resourceName is null ? null : assembly.GetManifestResourceStream(resourceName);
        if (source is null)
            throw new InvalidOperationException($"Встроенный ресурс UTool не найден: {name}");

        using var output = new MemoryStream();
        source.CopyTo(output);
        return output.ToArray();
    }

}
