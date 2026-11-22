@echo off
rem 桌面端本机构建/运行脚本（Windows，无需证书）
rem 用法：在“普通 Windows 终端”里双击或执行 scripts\build-desktop.cmd
rem 不要通过 DSH Agent 的受限 shell 跑：那里 cc-rs 无法用管道拉起 cl，会报 zstd/sqlite 编译失败。

setlocal
set "ROOT=%~dp0.."
cd /d "%ROOT%"

set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
  echo [x] 找不到 vswhere，请先安装 Visual Studio 2022 Build Tools（含 C++ 桌面开发）。
  exit /b 1
)

for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSDIR=%%i"
if not defined VSDIR (
  echo [x] 找不到 VS 2022 C++ 工具链。
  exit /b 1
)

call "%VSDIR%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 (
  echo [x] vcvars64 初始化失败。
  exit /b 1
)

if not exist "C:\tmp" mkdir "C:\tmp"
set "TMP=C:\tmp"
set "TEMP=C:\tmp"

echo [1/2] 构建 web 前端...
pushd web
call npm run build || (popd & exit /b 1)
popd

echo [2/2] 构建并启动 Tauri 桌面端（无边框）...
cargo run -p mt-app
endlocal
