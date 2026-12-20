# WinBelt one-line Windows installer
# Usage: irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
param(
    [string]$Version = "latest",
    [string]$Repo = "LexianLix/WinBelt",
    [string]$InstallDir = "$env:LOCALAPPDATA\WinBelt\bin"
)

$ErrorActionPreference = "Stop"

Write-Host ""
Write-Host "  WinBelt Installer — The missing Seatbelt & native Rust runtime for AI agents on Windows" -ForegroundColor Cyan
Write-Host ""

if ([System.Environment]::Is64BitOperatingSystem -eq $false) {
    throw "WinBelt currently ships prebuilt binaries for 64-bit Windows (x86_64). Build from source via `cargo install winbelt`."
}

$apiUrl = if ($Version -eq "latest") {
    "https://api.github.com/repos/$Repo/releases/latest"
} else {
    "https://api.github.com/repos/$Repo/releases/tags/$Version"
}

Write-Host "[1/4] Fetching release metadata from GitHub ($Repo)..." -ForegroundColor Gray
$headers = @{ "User-Agent" = "WinBelt-Installer/1.0" }
$release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
$tag = $release.tag_name
$zipAsset = $release.assets | Where-Object { $_.name -like "*x86_64-pc-windows-msvc.zip" } | Select-Object -First 1
if (-not $zipAsset) {
    throw "Could not find Windows x86_64 ZIP asset in release $tag."
}

$tmpDir = Join-Path $env:TEMP ("winbelt-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    $zipPath = Join-Path $tmpDir $zipAsset.name
    Write-Host "[2/4] Downloading $($zipAsset.name) ($tag)..." -ForegroundColor Gray
    Invoke-WebRequest -Uri $zipAsset.browser_download_url -OutFile $zipPath -UseBasicParsing

    # Verify SHA256 if SHA256SUMS.txt is published
    $sumAsset = $release.assets | Where-Object { $_.name -eq "SHA256SUMS.txt" } | Select-Object -First 1
    if ($sumAsset) {
        $sumPath = Join-Path $tmpDir "SHA256SUMS.txt"
        Invoke-WebRequest -Uri $sumAsset.browser_download_url -OutFile $sumPath -UseBasicParsing
        $expectedLine = Get-Content $sumPath | Where-Object { $_ -match [regex]::Escape($zipAsset.name) } | Select-Object -First 1
        if ($expectedLine) {
            $expectedHash = ($expectedLine -split '\s+')[0].Trim().ToLower()
            $actualHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower()
            if ($expectedHash -ne $actualHash) {
                throw "SHA256 mismatch! Expected $expectedHash, got $actualHash"
            }
            Write-Host "      SHA256 verified ($actualHash)" -ForegroundColor DarkGreen
        }
    }

    Write-Host "[3/4] Installing winbelt.exe -> $InstallDir" -ForegroundColor Gray
    $extractDir = Join-Path $tmpDir "extracted"
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
    $exe = Get-ChildItem -Path $extractDir -Recurse -Filter "winbelt.exe" | Select-Object -First 1
    if (-not $exe) {
        throw "winbelt.exe not found inside archive."
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Path $exe.FullName -Destination (Join-Path $InstallDir "winbelt.exe") -Force

    # Add InstallDir to User PATH cleanly without duplicates
    Write-Host "[4/4] Updating User PATH..." -ForegroundColor Gray
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $entries = @()
    if ($userPath) {
        $entries = $userPath -split ';' | Where-Object { $_ -and $_.Trim() -ne "" }
    }
    if (-not ($entries | Where-Object { $_.TrimEnd('\').ToLower() -eq $InstallDir.TrimEnd('\').ToLower() })) {
        $newPath = ($entries + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    }
    if (-not ($env:Path -split ';' | Where-Object { $_.TrimEnd('\').ToLower() -eq $InstallDir.TrimEnd('\').ToLower() })) {
        $env:Path = "$InstallDir;$env:Path"
    }

    Write-Host ""
    Write-Host "  WinBelt $tag installed successfully!" -ForegroundColor Green
    Write-Host ""
    Write-Host "  Next steps:" -ForegroundColor White
    Write-Host "    winbelt doctor --fix          # Audit & auto-fix Windows Git/UTF-8 traps"
    Write-Host "    winbelt setup --apply         # Auto-configure Claude Code, Cursor, Codex, Antigravity, Gemini CLI"
    Write-Host "    winbelt hook install-claude   # Enable PreToolUse safety guard & PostToolUse lock diagnosis"
    Write-Host ""
} finally {
    Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
