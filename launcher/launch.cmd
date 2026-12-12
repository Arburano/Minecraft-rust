@echo off
rem Development launcher: starts the client in offline mode from a release
rem build of this repository (development and private tests only,
rem docs/legal.md rule 7). Usage: launch.cmd [extra client arguments]
setlocal
cd /d "%~dp0.."

if not exist "target\release\client.exe" (
    echo The game is not built yet. Build it with:
    echo     cargo build --release -p client
    pause
    exit /b 1
)

rem The client takes the offline name once: the default is added only when the
rem caller does not pass one of its own.
set "NAME=--offline-name Player"
echo %* | findstr /C:"--offline-name" >nul && set "NAME="

start "Voxel Engine" "target\release\client.exe" %NAME% %*
