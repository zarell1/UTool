@echo off
setlocal

set "ROOT=%~dp0"
set "NATIVE=%ROOT%GeneralApp.Injector.Native"
set "UPSTREAM=%ROOT%native\upstream"
set "OUT=%NATIVE%\bin\Release"
set "BUILD_X64=%ROOT%build\bridge-msvc-x64"
set "BUILD_X86=%ROOT%build\bridge-msvc-x86"

where cmake.exe >nul 2>nul
if errorlevel 1 (
  echo [build_native] cmake.exe was not found
  exit /b 1
)
where cl.exe >nul 2>nul
if not errorlevel 1 goto :have_cl
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
  echo [build_native] MSVC and vswhere.exe were not found
  exit /b 1
)
for /f "usebackq tokens=*" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%I"
if not defined VSINSTALL (
  echo [build_native] Visual Studio C++ tools were not found
  exit /b 1
)
call "%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1
:have_cl

if not exist "%OUT%" mkdir "%OUT%"
cmake -S "%UPSTREAM%" -B "%BUILD_X64%" -A x64 -DBUILD_TESTING=ON
if errorlevel 1 exit /b 1
cmake --build "%BUILD_X64%" --config Release --target UToolBridge
if errorlevel 1 exit /b 1
copy /y "%BUILD_X64%\bin\bridge\bridge_injector.dll" "%OUT%\bridge_injector.dll" >nul
if errorlevel 1 exit /b 1

cmake -S "%UPSTREAM%" -B "%BUILD_X86%" -A Win32 -DBUILD_TESTING=ON
if errorlevel 1 exit /b 1
cmake --build "%BUILD_X86%" --config Release --target UToolBridge
if errorlevel 1 exit /b 1
copy /y "%BUILD_X86%\bin\bridge\bridge_injector_x86.dll" "%OUT%\bridge_injector_x86.dll" >nul
if errorlevel 1 exit /b 1

call "%ROOT%build_native_x86.cmd"
if errorlevel 1 exit /b 1

echo [build_native] OK: x64 and x86 bridge DLLs plus x86 helper
exit /b 0
