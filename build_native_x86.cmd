@echo off
setlocal

set "ROOT=%~dp0"
set "SRC=%ROOT%GeneralApp.Injector.Native"
set "OUT=%SRC%\bin\Release"
set "INT=%SRC%\obj\Release\x86"

if not exist "%INT%" mkdir "%INT%"
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
  echo [build_native_x86] vswhere.exe was not found
  exit /b 1
)
for /f "usebackq tokens=*" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%I"
if not defined VSINSTALL (
  echo [build_native_x86] Visual Studio C++ tools were not found
  exit /b 1
)
call "%VSINSTALL%\VC\Auxiliary\Build\vcvars32.bat" >nul
if errorlevel 1 exit /b 1
set "CL="

cl.exe /nologo /O2 /Oi /GL /GS- /MT /std:c++17 /W3 /DUNICODE /D_UNICODE /D_WIN32_WINNT=0x0601 ^
  /Fo"%INT%\injector_helper.obj" "%SRC%\injector_helper.cpp" ^
  /link user32.lib /LTCG /OPT:REF /OPT:ICF /SUBSYSTEM:CONSOLE /MACHINE:X86 /OUT:"%OUT%\injector_helper_x86.exe"
if errorlevel 1 exit /b 1

if not exist "%OUT%\injector_helper_x86.exe" exit /b 1
echo [build_native_x86] OK: %OUT%\injector_helper_x86.exe
exit /b 0
