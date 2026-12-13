@echo off
title Build GTA VI Co-op Mod (dxgi.dll + coop_core.dll)
cd /d "%~dp0"
echo [1/3] Running unit tests...
cargo test --workspace
if errorlevel 1 (
    echo TESTS FAILED!
    pause
    exit /b 1
)
echo [2/3] Building release (dxgi.dll + coop_core.dll)...
cargo build --release --workspace
if errorlevel 1 (
    echo BUILD FAILED!
    pause
    exit /b 1
)
if exist "C:\Larp-Oficial\mods\coopStuff" (
    echo [3/3] Updating coop_core.dll in C:\Larp-Oficial\mods\coopStuff (press F6 in game to hot-reload)...
    copy /y "target\release\coop_core.dll" "C:\Larp-Oficial\mods\coopStuff\coop_core.dll" >nul
) else if exist "C:\Larp-Oficial\bin\coopStuff" (
    echo [3/3] Updating coop_core.dll in C:\Larp-Oficial\bin\coopStuff (press F6 in game to hot-reload)...
    copy /y "target\release\coop_core.dll" "C:\Larp-Oficial\bin\coopStuff\coop_core.dll" >nul
)
echo.
echo Build finished successfully!
pause
