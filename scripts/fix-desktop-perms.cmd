@echo off
rem Run this as Administrator once. Adds exclusions and pre-creates the data dir.
setlocal
set "DATA=%LOCALAPPDATA%\MusicShelf"
echo [1/4] mkdir %DATA%
if not exist "%DATA%" mkdir "%DATA%"
echo [2/4] pre-create empty sqlite file (helps if create-new-file is blocked)
if not exist "%DATA%\music-shelf.db" type nul > "%DATA%\music-shelf.db"
echo [3/4] Defender exclusions (needs admin)
powershell -NoProfile -Command "Add-MpPreference -ExclusionPath \"%DATA%\""
powershell -NoProfile -Command "Add-MpPreference -ExclusionPath \"D:\workspace\music-tagger\target\""
powershell -NoProfile -Command "Add-MpPreference -ExclusionProcess \"mt-app.exe\""
echo [4/4] grant current user full control on data dir
icacls "%DATA%" /grant "%USERNAME%:(OI)(CI)F" /T /Q
echo.
echo Done. Now double-click target\debug\mt-app.exe
pause