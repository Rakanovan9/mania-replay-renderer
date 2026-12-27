@echo off
rem Builds the Windows download into "dist\Mania Replay Renderer\". Needs Rust and Python.
rem ffmpeg.exe and its licence folder are copied from packaging\ffmpeg\ when that folder is there.
setlocal
cd /d "%~dp0"
set "CARGO=%CARGO_HOME%"
if not defined CARGO set "CARGO=%USERPROFILE%\.cargo"

rem no folder names of this computer in the program
set "RUSTFLAGS="
set "CARGO_ENCODED_RUSTFLAGS="
rem the program is copied from the folder below
set "CARGO_TARGET_DIR="
set "OUT=dist\Mania Replay Renderer"
if exist "%OUT%\" (
    echo "%OUT%" is already there: move or delete it first, its videos folder may have videos in it.
    exit /b 1
)
python --version >nul 2>&1 || (
    echo Python is missing.
    exit /b 1
)
if not exist target mkdir target
>"target\remap.toml" echo [build]
>>"target\remap.toml" echo rustflags = ['--remap-path-prefix=%CARGO%=cargo', '--remap-path-prefix=%CD%=.']
cargo build --release --locked --config target\remap.toml || exit /b 1

mkdir "%OUT%\licences" || exit /b 1
copy /y "target\release\mania-replay-renderer.exe" "%OUT%\Mania Replay Renderer.exe" >nul || exit /b 1
copy /y "packaging\windows.txt" "%OUT%\READ ME.txt" >nul || exit /b 1
copy /y LICENSE "%OUT%\LICENSE.txt" >nul || exit /b 1
copy /y "fonts\OFL.txt" "%OUT%\licences\Barlow font.txt" >nul || exit /b 1
python tools\licences.py x86_64-pc-windows-gnu "%OUT%\licences\Rust libraries.txt" || exit /b 1
if exist "packaging\ffmpeg\" xcopy /e /i /y /q "packaging\ffmpeg" "%OUT%" >nul

echo Done: %OUT%
if not exist "%OUT%\ffmpeg.exe" echo ffmpeg.exe is not in it: the program then uses the ffmpeg on PATH.
