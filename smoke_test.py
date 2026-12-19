from pathlib import Path


ROOT = Path(__file__).resolve().parent


def read(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def test_bridge_assets() -> None:
    service = read("GeneralApp.Wpf/BridgeService.cs")
    version = service.split('private const string BridgeVersion = "', 1)[1].split('"', 1)[0]
    for path in (
        "GeneralApp.Wpf/Assets/utool_console_bridge.lua",
        "GeneralApp.Wpf/Assets/utool_console_bridge_menu.lua",
    ):
        assert f"-- UTool Bridge Version: {version}" in read(path)

    assert 'BridgeDataDirName = "utool_bridge"' in service
    assert "EmbeddedAssets.ReadText(ClientBridgeFileName)" in service
    assert "EmbeddedAssets.ReadText(MenuBridgeFileName)" in service
    assert "Environment.CurrentDirectory" not in service


def test_console_and_chat_capture() -> None:
    service = read("GeneralApp.Wpf/BridgeService.cs")
    client = read("GeneralApp.Wpf/Assets/utool_console_bridge.lua")
    menu = read("GeneralApp.Wpf/Assets/utool_console_bridge_menu.lua")
    native = read("native/upstream/src/dllmain.cpp")

    assert "SyncNativeChatOutput();" in service
    assert "SyncNativeConsoleOutput();" in service
    assert "SyncConsoleLog();" in service
    assert "installChatCapture" in client
    assert "net.Receivers[key] = wrappedReceiver" in client
    assert "pcall(downstreamReceiver, ...)" in client
    assert "RunConsoleCommand" in client
    assert "RunConsoleCommand" in menu
    assert "DispatchUserMessage" in native
    assert 'FindTable("networkstring")' in native
    assert '"chat_Local"' in native
    assert 'L"queue_"' in native


def test_native_bridge() -> None:
    injector = read("GeneralApp.Wpf/InjectorService.cs")
    native = read("native/upstream/src/dllmain.cpp")
    runner = read("GeneralApp.Injector.Native/lua_runner.cpp")
    project = read("GeneralApp.Wpf/GeneralApp.Wpf.csproj")
    cmake_file = read("native/upstream/CMakeLists.txt")

    assert 'ExtractAsset("bridge_injector.dll"' in injector
    assert 'ExtractAsset("bridge_injector_x86.dll"' in injector
    assert 'ExtractAsset("injector_helper_x86.exe"' in injector
    assert "IsWow64Process" in injector
    assert "InjectX86" in injector
    assert "InstallWindowHook" in native
    assert 'NativeDataPath(L"console_native_v1.log")' in native
    assert "OPEN_ALWAYS" in native
    assert "x86 window hook ready" in native
    assert "#define UTOOL_THISCALL __thiscall" in native
    assert "UTOOL_THISCALL*)(void*, const char*)" in native
    assert "CreateRemoteThread" in injector
    assert "WaitForSessionFile" in injector
    assert "UToolHookBootstrap" in injector
    assert "GetLuaInterface(kClientRealm)" in runner
    assert "AddThreadedCall" in runner
    assert "WaitForSingleObject(completed, 10000)" in runner
    assert "ProtectClientAssets" not in project
    assert "GeneralApp.Wpf.Assets.bridge_injector.dll" in project
    assert "GeneralApp.Wpf.Assets.bridge_injector_x86.dll" in project
    assert "GeneralApp.Wpf.Assets.injector_helper_x86.exe" in project
    assert "AssetMatches" in injector
    assert "SHA256.HashData" in injector
    assert "MultiThreaded" in cmake_file


def test_google_and_rating() -> None:
    google = read("GeneralApp.Wpf/GoogleSheetsService.cs")
    html = read("GeneralApp.Wpf/Assets/app.html")
    window = read("GeneralApp.Wpf/MainWindow.xaml.cs")

    assert '["response_type"] = "code"' in google
    assert '["access_type"] = "offline"' in google
    assert '["code_challenge_method"] = "S256"' in google
    assert "ProtectedData.Protect" in google
    assert "GetStatusAsync" in google
    assert 'fields=spreadsheetId' in google
    assert '["hasAccess"]' in google
    assert '"rating_apply_results"' in window
    assert '"rating_sync_results"' in window
    assert '"rating_undo_delete"' in window
    assert "ba info ${person.steamId}" in html
    assert "rating_sync_results" in html
    assert "kind !== 'sync'" in html
    assert "TryDisciplineCount" in google
    assert "duplicateSteamIds" in google
    assert 'ApplyValueUpdatesAsync(valueUpdates, "RAW")' in google
    assert "rating_apply_results" in html
    assert 'id="rating-run" class="rating-action-main primary" type="button">' in html
    assert "Сначала нажмите «Войти» и подключите Google-аккаунт" in html
    assert "appendAutomationLog(`Запуск остановлен: ${message}`" in html


def test_portable_runtime() -> None:
    project = read("GeneralApp.Wpf/GeneralApp.Wpf.csproj")
    paths = read("GeneralApp.Wpf/AppPaths.cs")
    locator = read("GeneralApp.Wpf/GameLocator.cs")
    webview = read("GeneralApp.Wpf/WebView2RuntimeService.cs")
    window = read("GeneralApp.Wpf/MainWindow.xaml.cs")
    app = read("GeneralApp.Wpf/App.xaml.cs")

    assert "<TargetFramework>net8.0-windows10.0.17763.0</TargetFramework>" in project
    assert "<PlatformTarget>x64</PlatformTarget>" in project
    assert "<SelfContained>true</SelfContained>" in project
    assert "CopyToOutputDirectory" not in project
    assert "SpecialFolder.LocalApplicationData" in paths
    assert "AppPaths.WebView" in window
    assert 'GmodAppId = "4000"' in locator
    assert "libraryfolders.vdf" in locator
    assert "DriveInfo.GetDrives()" in locator
    assert "Process.GetProcessesByName(\"steam\")" in locator
    assert "MicrosoftEdgeWebView2Setup.exe" in webview
    assert "MicrosoftEdgeWebView2RuntimeInstallerX64.exe" in webview
    assert "ReleaseInstallerUrl" in webview
    assert "AppContext.BaseDirectory" in webview
    assert "webview2-offline-installer-start" in webview
    assert "Stage official WebView2 offline installer" in read(".github/workflows/release.yml")
    assert '"/silent /install"' in webview
    assert 'Verb = requiresElevation ? "runas"' in webview
    assert 'new MainWindow().Show();' in app
    assert 'TimeSpan.FromMinutes(2)' in webview
    assert 'TimeSpan.FromMinutes(8)' in webview
    assert 'WriteStartupError("main-window", ex)' in app


def test_release_pipeline() -> None:
    workflow = read(".github/workflows/release.yml")
    updater = read("GeneralApp.Wpf/UpdateService.cs")
    updater_program = read("GeneralApp.Updater/Program.cs")
    html = read("GeneralApp.Wpf/Assets/app.html")

    assert "zarell1/UTool-Releases/releases/latest/download/manifest.json" in updater
    assert "CacheControlHeaderValue { NoCache = true, NoStore = true }" in updater
    assert "await startAppUpdate();" in html
    assert "5 * 60 * 1000" in html
    assert "sign-authenticode.ps1" in workflow
    assert "AUTHENTICODE_PFX_BASE64" in workflow
    assert "obfuscate-client.ps1" not in workflow
    assert "release/UTool.exe" in workflow
    assert (ROOT / "VERSION").is_file()
    assert (ROOT / "scripts" / "version.py").is_file()
    assert 'UTool-$Version-offline.zip' in read("scripts/package-release.ps1")
    assert "draft = $true" in workflow
    assert "make_latest = 'true'" in workflow
    assert "MicrosoftEdgeWebView2RuntimeInstallerX64.exe" in workflow
    assert "IncludeAllContentForSelfExtract=true" not in workflow
    assert "--target-exe" in updater
    assert 'case "--target-exe"' in updater_program
    assert "CopyAll" not in updater_program

    cargo = read("utool-rs/Cargo.toml")
    rust_assets = read("utool-rs/src/assets.rs")
    assert 'name = "utool-rs"' in cargo
    assert "include_str!(\"../../GeneralApp.Wpf/Assets/app.html\")" in rust_assets
    assert "bridge_injector.dll" in rust_assets
    assert "cargo build --release --manifest-path utool-rs/Cargo.toml" in workflow


if __name__ == "__main__":
    test_bridge_assets()
    test_console_and_chat_capture()
    test_native_bridge()
    test_google_and_rating()
    test_portable_runtime()
    test_release_pipeline()
    print("Smoke tests passed.")
