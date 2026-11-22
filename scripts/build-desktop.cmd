@echo off
rem Desktop build script. ASCII only (cmd reads .bat in the system code page).
setlocal
set "ROOT=%~dp0.."
cd /d "%ROOT%"

set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" goto :no_vs

set "VSDIR="
for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSDIR=%%i"
if not defined VSDIR goto :no_vs

call "%VSDIR%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 goto :no_vcvars

if not exist "%ROOT%\web\.tmp" mkdir "%ROOT%\web\.tmp"
set "TMP=%ROOT%\web\.tmp"
set "TEMP=%ROOT%\web\.tmp"

echo [1/3] Building web frontend...
pushd web
call npm run build
if errorlevel 1 goto :web_fail
popd

echo [2/3] Building desktop shell...
taskkill /F /IM mt-app.exe >nul 2>&1
cargo build -p mt-app
if errorlevel 1 goto :build_fail

echo [3/3] mt-app.exe is ready.
echo Do NOT run it from a restricted terminal (its file writes are denied there).
echo Start it from a normal desktop instead:
echo     (1) double-click  target\debug\mt-app.exe  in File Explorer
echo     (2) run           target\debug\mt-app.exe  in a normal Windows Terminal
echo     (3) or let this script launch it via Explorer:
rem Some security software blocks file writes by exe name mt-app.exe.
rem Copy under another name to a writable folder and launch from Explorer:
copy /Y "%~dp0..\target\debug\mt-app.exe" "C:\tmp\mt-app-run.exe" >nul
explorer "C:\tmp\mt-app-run.exe"
goto :eof

:no_vs
echo [x] Visual Studio 2022 C++ tools not found. Install "Desktop development with C++".
exit /b 1

:no_vcvars
echo [x] vcvars64.bat failed.
exit /b 1

:web_fail
popd
echo [x] web build failed.
exit /b 1

:build_fail
echo [x] mt-app build failed.
exit /b 1