# Installs the Notes desktop app for the current Windows user: builds the
# release, copies it to %LOCALAPPDATA%\Programs\Notes and adds a Start menu
# shortcut, which is what Windows Search finds. Run it again to update.
#
#   powershell -ExecutionPolicy Bypass -File client\desktop\install.ps1
#
# Uninstall: delete %LOCALAPPDATA%\Programs\Notes and the "Notes" shortcut
# in the Start menu. Your notes stay in %APPDATA%\notes-app until you sign
# out in the app.

$ErrorActionPreference = "Stop"
$crate = $PSScriptRoot

Push-Location $crate
try {
    # Cargo reports progress on stderr, which Windows PowerShell turns into
    # errors when stderr is redirected; the exit code says how it went.
    $ErrorActionPreference = "Continue"
    cargo build --release --locked
    $built = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    if ($built -ne 0) { throw "the build failed" }
} finally {
    Pop-Location
}

$target = Join-Path $env:LOCALAPPDATA "Programs\Notes"
New-Item -ItemType Directory -Force $target | Out-Null

# A running copy keeps the file locked until it has fully exited.
$running = Get-Process -Name "Notes" -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -eq (Join-Path $target "Notes.exe") }
if ($running) {
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

Copy-Item (Join-Path $crate "target\release\notes.exe") (Join-Path $target "Notes.exe") -Force

$programs = [Environment]::GetFolderPath("Programs")
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut((Join-Path $programs "Notes.lnk"))
$link.TargetPath = Join-Path $target "Notes.exe"
$link.WorkingDirectory = $target
$link.IconLocation = (Join-Path $target "Notes.exe") + ",0"
$link.Description = "Notes: end-to-end encrypted notes"
$link.Save()

Write-Host "Installed to $target. Find it as 'Notes' in Start or Windows Search."
