# WinBelt rigorous benchmark (output-verified, Median + P95 + Min/Max + 30-step Agent Workload)
param(
    [int]$Runs = 15,
    [string]$WinBeltExe = ".\target\release\winbelt.exe"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $WinBeltExe)) {
    throw "WinBelt binary not found at $WinBeltExe. Run `cargo build --release --bin winbelt` first."
}

$versionStr = (& $WinBeltExe --version).Trim()
$binBytes = (Get-Item $WinBeltExe).Length
$binMb = [math]::Round($binBytes / 1MB, 2)

function Assert-CommandOk([string]$Label, [scriptblock]$Block, [string]$ExpectedSubstr) {
    $out = (& $Block | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Verification failed for '$Label': exit code $LASTEXITCODE"
    }
    if ($ExpectedSubstr -and -not $out.Contains($ExpectedSubstr)) {
        throw "Output mismatch for '$Label': expected '$ExpectedSubstr', got '$out'"
    }
}

function Measure-Stats([scriptblock]$Block, [int]$N) {
    # 2 warmup runs
    for ($w = 0; $w -lt 2; $w++) { & $Block | Out-Null }
    $samples = New-Object System.Collections.Generic.List[double]
    for ($i = 0; $i -lt $N; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $Block | Out-Null
        $sw.Stop()
        if ($LASTEXITCODE -ne 0) {
            throw "Command failed during benchmark run $($i + 1) with exit $LASTEXITCODE"
        }
        $samples.Add($sw.Elapsed.TotalMilliseconds)
    }
    $sorted = $samples | Sort-Object
    $median = $sorted[[int][math]::Floor($N / 2)]
    $p95Idx = [math]::Min($N - 1, [int][math]::Ceiling($N * 0.95) - 1)
    $p95 = $sorted[$p95Idx]
    [pscustomobject]@{
        Median = [math]::Round($median, 1)
        P95    = [math]::Round($p95, 1)
        Min    = [math]::Round($sorted[0], 1)
        Max    = [math]::Round($sorted[$N - 1], 1)
    }
}

$pwsh = Get-Command pwsh -ErrorAction SilentlyContinue
$gitBash = "D:\Git\bin\bash.exe"
if (-not (Test-Path $gitBash)) { $gitBash = "C:\Program Files\Git\bin\bash.exe" }
$hasBash = Test-Path $gitBash

Write-Output "=== $versionStr Rigorous Benchmark ($Runs runs/test, 2 warmups, output-verified) ==="
Write-Output "Binary: $WinBeltExe ($binMb MB / $binBytes bytes)"
Write-Output ""

# 1. Pipeline cold-start (verified identical output: HELLO_WINBELT)
$bWbPipe   = { & $WinBeltExe exec 'echo hello_WinBelt | grep -i winbelt | tr a-z A-Z' }
$bPs5Pipe  = { & powershell.exe -NoProfile -Command "Write-Output 'hello_WinBelt' | Select-String -Pattern 'winbelt' | ForEach-Object { `$_.ToString().ToUpper() }" }
$bPwshPipe = { & pwsh -NoProfile -Command "Write-Output 'hello_WinBelt' | Select-String -Pattern 'winbelt' | ForEach-Object { `$_.ToString().ToUpper() }" }
$bBashPipe = { & $gitBash -c 'echo hello_WinBelt | grep -i winbelt | tr a-z A-Z' }

Assert-CommandOk "WinBelt pipeline" $bWbPipe "HELLO_WINBELT"
Assert-CommandOk "PS5 pipeline"     $bPs5Pipe "HELLO_WINBELT"
if ($pwsh)    { Assert-CommandOk "PS7 pipeline"      $bPwshPipe "HELLO_WINBELT" }
if ($hasBash) { Assert-CommandOk "Git Bash pipeline" $bBashPipe "HELLO_WINBELT" }

$sWbPipe   = Measure-Stats $bWbPipe $Runs
$sPs5Pipe  = Measure-Stats $bPs5Pipe $Runs
$sPwshPipe = if ($pwsh)    { Measure-Stats $bPwshPipe $Runs } else { $null }
$sBashPipe = if ($hasBash) { Measure-Stats $bBashPipe $Runs } else { $null }

Write-Output "1. 3-stage pipeline cold start (verified output == HELLO_WINBELT):"
Write-Output ("   WinBelt      : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sWbPipe.Median, $sWbPipe.P95, $sWbPipe.Min, $sWbPipe.Max)
if ($sBashPipe) { Write-Output ("   Git Bash     : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sBashPipe.Median, $sBashPipe.P95, $sBashPipe.Min, $sBashPipe.Max) }
if ($sPwshPipe) { Write-Output ("   PowerShell 7 : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sPwshPipe.Median, $sPwshPipe.P95, $sPwshPipe.Min, $sPwshPipe.Max) }
Write-Output ("   PowerShell 5 : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sPs5Pipe.Median, $sPs5Pipe.P95, $sPs5Pipe.Min, $sPs5Pipe.Max)

# 2. Recursive code search (crates/)
$bWbGrep   = { & $WinBeltExe exec 'grep -rn "ProcessJob" crates/' }
$bPs5Grep  = { & powershell.exe -NoProfile -Command 'Get-ChildItem -Recurse -File crates | Select-String -Pattern "ProcessJob"' }
$bBashGrep = { & $gitBash -c 'grep -rn "ProcessJob" crates/' }

Assert-CommandOk "WinBelt grep" $bWbGrep "ProcessJob"
Assert-CommandOk "PS5 grep"     $bPs5Grep "ProcessJob"
if ($hasBash) { Assert-CommandOk "Git Bash grep" $bBashGrep "ProcessJob" }

$sWbGrep   = Measure-Stats $bWbGrep $Runs
$sPs5Grep  = Measure-Stats $bPs5Grep $Runs
$sBashGrep = if ($hasBash) { Measure-Stats $bBashGrep $Runs } else { $null }

Write-Output "2. Recursive code search across crates/ (verified match: ProcessJob):"
Write-Output ("   WinBelt      : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sWbGrep.Median, $sWbGrep.P95, $sWbGrep.Min, $sWbGrep.Max)
if ($sBashGrep) { Write-Output ("   Git Bash     : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sBashGrep.Median, $sBashGrep.P95, $sBashGrep.Min, $sBashGrep.Max) }
Write-Output ("   PowerShell 5 : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sPs5Grep.Median, $sPs5Grep.P95, $sPs5Grep.Min, $sPs5Grep.Max)

# 3. Port radar
$bWbPorts = { & $WinBeltExe ports }
$bNetstat = { & netstat.exe -ano }
$sWbPorts = Measure-Stats $bWbPorts $Runs
$sNetstat = Measure-Stats $bNetstat $Runs
Write-Output "3. Listening port radar:"
Write-Output ("   WinBelt ports: median {0} ms | p95 {1} ms (resolves process name + exe path + JSON)" -f $sWbPorts.Median, $sWbPorts.P95)
Write-Output ("   netstat -ano : median {0} ms | p95 {1} ms (raw PIDs only)" -f $sNetstat.Median, $sNetstat.P95)

# 4. Kernel AppContainer Seatbelt (--keep-acl repeat)
$acDir = Join-Path $env:TEMP ("winbelt_bench_ac_" + $PID)
New-Item -ItemType Directory -Force -Path $acDir | Out-Null
try {
    & $WinBeltExe box --kernel --no-net --keep-acl --workspace $acDir 'cmd /c echo AC_OK' | Out-Null
    $bAc = { & $WinBeltExe box --kernel --no-net --keep-acl --workspace $acDir 'cmd /c echo AC_OK' }
    Assert-CommandOk "WinBelt AppContainer" $bAc "AC_OK"
    $sAc = Measure-Stats $bAc $Runs
    Write-Output "4. Kernel AppContainer sandbox (--kernel --no-net --keep-acl repeat):"
    Write-Output ("   WinBelt box  : median {0} ms | p95 {1} ms | range {2}-{3} ms" -f $sAc.Median, $sAc.P95, $sAc.Min, $sAc.Max)
} finally {
    & $WinBeltExe box --revoke-acl --workspace $acDir | Out-Null
    Remove-Item $acDir -Recurse -Force -ErrorAction SilentlyContinue
}

# 5. Simulated Agent Session Workload (30 consecutive commands: 10 grep + 10 find + 10 wc/head)
Write-Output "5. Simulated 30-command AI Agent coding session (10x grep + 10x find + 10x head/wc):"
$swWb = [System.Diagnostics.Stopwatch]::StartNew()
for ($i = 0; $i -lt 10; $i++) {
    & $WinBeltExe exec 'grep -rn "ProcessJob" crates/ | wc -l' | Out-Null
    & $WinBeltExe exec 'find crates -name "*.rs" | wc -l' | Out-Null
    & $WinBeltExe exec 'head -n 20 Cargo.toml | wc -l' | Out-Null
}
$swWb.Stop()
$wbSessSec = [math]::Round($swWb.Elapsed.TotalSeconds, 2)

$swPs5 = [System.Diagnostics.Stopwatch]::StartNew()
for ($i = 0; $i -lt 10; $i++) {
    & powershell.exe -NoProfile -Command '(Get-ChildItem -Recurse -File crates | Select-String "ProcessJob").Count' | Out-Null
    & powershell.exe -NoProfile -Command '(Get-ChildItem -Recurse -Filter "*.rs" crates).Count' | Out-Null
    & powershell.exe -NoProfile -Command '(Get-Content Cargo.toml -TotalCount 20).Count' | Out-Null
}
$swPs5.Stop()
$ps5SessSec = [math]::Round($swPs5.Elapsed.TotalSeconds, 2)

$bashSessSec = "N/A"
if ($hasBash) {
    $swBash = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt 10; $i++) {
        & $gitBash -c 'grep -rn "ProcessJob" crates/ | wc -l' | Out-Null
        & $gitBash -c 'find crates -name "*.rs" | wc -l' | Out-Null
        & $gitBash -c 'head -n 20 Cargo.toml | wc -l' | Out-Null
    }
    $swBash.Stop()
    $bashSessSec = [math]::Round($swBash.Elapsed.TotalSeconds, 2)
}

Write-Output "   WinBelt      : $wbSessSec s"
Write-Output "   Git Bash     : $bashSessSec s"
Write-Output "   PowerShell 5 : $ps5SessSec s"
