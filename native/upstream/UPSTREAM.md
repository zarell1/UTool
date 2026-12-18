# Upstream bridge source

`src/` is copied from `zarell1/gmod-headless-client` commit
`68c9c2cfe98b62bc97ae4ecf6bb38e9c4891a8b2`. The source command path was
adapted from UTool commit `23d608a92275e79be39401954bf9495415e0ad06`.

The bridge captures console output through Source's `ICvar` display sink and
captures chat with hooks documented by upstream. It uses the files in
`%LOCALAPPDATA%/UTool/bridge/`:

- `queue_<pid>_<creation-filetime>/` for commands and acknowledgements;
- `console_native_v2.log` for raw console output;
- `chat_native_v5.jsonl` for structured chat events.

The upstream Windows build targets x64. This repository's CMake target also
compiles x86 by selecting MinHook's 32-bit disassembler and defining
`UTOOL_X86`. The x86 command dispatcher uses a window-message hook, but the
chat capture routines and pinned `tier0.dll` prologues are x64-specific; those
hooks are disabled in x86 builds. The x86 build instead attempts to register
the Source `GAMEEVENTSMANAGER002` listener for `player_say`; bridge logs record
whether the interface was found and whether registration succeeded. Actual event
delivery and field compatibility still need validation in 32-bit GMod. The native ICvar capture is also disabled
unless its `vstdlib.dll` SHA-256 matches the verified x64 build. Therefore an
x86 build can dispatch commands, while output capture falls back to GMod's
`console.log` when that file is available. Full x86 parity remains unverified.

Automatic installation into the game directory is disabled. A supported
module loading mechanism that accepts files outside GMod has not been verified.
`session_<pid>_<creation-filetime>.txt` reports protocol, architecture and
command channel readiness. The client Lua status is written after Lua initialization.

UTool publishes one UTF-8 `.cmd` file per command using an atomic rename.
The module claims it by renaming it to `.claimed` before dispatch. The claim
prevents duplicate execution of the same ID in the current game process.
The module publishes an `.ack` after the engine call returns. This confirms
submission to the console, since the engine API provides no server verdict.
UTool reports an unknown outcome after 15 seconds without an acknowledgement
and does not retry automatically.

Build both architectures and the x86 injector helper from the repository root
with `build_native.cmd`. The script stages the DLLs in
`GeneralApp.Injector.Native/bin/Release`; the existing WPF build and release
workflow then embed those assets under their established resource names.
MinHook is pinned to `c3fcafdc10146beb5919319d0683e44e3c30d537`; its license is
in `vendor/minhook/LICENSE.txt`.

## Editable command rules

Create `%LOCALAPPDATA%/UTool/bridge/command_rules.conf` as UTF-8. It is read
again for each command; editing it does not require restarting or rebuilding
the DLL. Each line maps the first command word to a replacement and a route:

```ini
# name = route : replacement
hello = server : say Hello
check = client : status
admin = auto : ba
```

For example `hello everyone` sends `say Hello everyone` to the server.
Names are matched without regard to case; the remaining arguments are appended
unchanged. `client` calls the client command interface, `server` calls the
server interface, and `auto` applies the normal UTool routing. Unmatched
commands retain their normal behavior. Rules do not chain or execute arbitrary
code. Delete or empty the file to clear all rules. Invalid or unreadable files
leave the last valid rules in effect and record an error in the bridge log in
`%TEMP%`. The file is limited to 64 KiB and 256 rules.
