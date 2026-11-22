@echo off
rem Desktop build script (ASCII only: cmd.exe reads .bat in the system code page).
rem Run this from YOUR OWN terminal, not through the agent shell.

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

echo [1/2] Building web frontend...
pushd web
call npm run build
if errorlevel 1 goto :web_fail
popd

echo [2/2] Building and starting desktop shell...
taskkill /F /IM mt-app.exe >nul 2>&1
cargo build -p mt-app
if errorlevel 1 goto :build_fail
rem 受限终端里 mt-app 被按只读对待，不要从这里 run。请用下面任意一种启动：
echo  (1) 资源管理器里双击  target\debug\mt-app.exe
echo  (2) 普通 Windows Terminal 里:  target\debug\mt-app.exe
echo  (3) 本脚本自动用 explorer 拉起（若当前会话有桌面）：
explorer "%~dp0..\target\debug\mt-app.exe"
goto :eof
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