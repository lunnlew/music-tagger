@echo off
rem Double-click to run mt-app with a log and pause. Forces no-tray mode.
setlocal
cd /d "%~dp0.."
set "MT_NO_TRAY=1"
set "LOG=%~dp0..\desktop-run.log"
echo ==== start %DATE% %TIME% ==== > "%LOG%"
target\debug\mt-app.exe >> "%LOG%" 2>&1
set "CODE=%ERRORLEVEL%"
echo ==== exit %CODE% ==== >> "%LOG%"
echo.
echo mt-app exited with code %CODE%
echo Log file: %LOG%
echo.
type "%LOG%"
pause