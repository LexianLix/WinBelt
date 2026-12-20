# WinBelt vs PowerShell 5.1 vs PowerShell 7 vs Git Bash real-world benchmark
param(
    [int]$Runs = 5,
    [string]$WinBeltExe = ".\target\release\winbelt.exe"
)

function Measure-MedianMs([scriptblock]$Block, [int]$N) {
    # 1 warmup run
    & $Block | Out-Null
    $samples = @()
    for ($i = 0; $i -lt $N; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $Block | Out-Null
        $sw.Stop()
        $samples += $sw.Elapsed.TotalMilliseconds
    }
    $sorted = $samples | Sort-Object
    [math]::Round($sorted[[int]($N / 2)], 1)
}

Write-Output "=== WinBelt v0.2.0 Benchmark (median of $Runs runs, warm cache) ==="

$wbPipe = Measure-MedianMs { & $WinBeltExe exec 'echo hello_WinBelt | grep -i winbelt | tr a-z A-Z' } $Runs
$ps5Pipe = Measure-MedianMs { & powershell.exe -NoProfile -Command "Write-Output 'hello_WinBelt' | Select-String -Pattern 'winbelt' | ForEach-Object { `$_.ToString().ToUpper() }" } $Runs
$pwsh = Get-Command pwsh -ErrorAction SilentlyContinue
$pwshPipe = if ($pwsh) { Measure-MedianMs { & pwsh -NoProfile -Command "Write-Output 'hello_WinBelt' | Select-String -Pattern 'winbelt' | ForEach-Object { `$_.ToString().ToUpper() }" } $Runs } else { "N/A" }
$gitBash = "D:\Git\bin\bash.exe"
if (-not (Test-Path $gitBash)) { $gitBash = "C:\Program Files\Git\bin\bash.exe" }
$bashPipe = if (Test-Path $gitBash) { Measure-MedianMs { & $gitBash -c 'echo hello_WinBelt | grep -i winbelt | tr a-z A-Z' } $Runs } else { "N/A" }

Write-Output "1. Shell pipeline cold-start:"
Write-Output "   WinBelt      : $wbPipe ms"
Write-Output "   Git Bash     : $bashPipe ms"
Write-Output "   PowerShell 7 : $pwshPipe ms"
Write-Output "   PowerShell 5 : $ps5Pipe ms"

$wbGrep = Measure-MedianMs { & $WinBeltExe exec 'grep -rn "ProcessJob" crates/' } $Runs
$ps5Grep = Measure-MedianMs { & powershell.exe -NoProfile -Command 'Get-ChildItem -Recurse crates | Select-String -Pattern "ProcessJob"' } $Runs
$bashGrep = if (Test-Path $gitBash) { Measure-MedianMs { & $gitBash -c 'grep -rn "ProcessJob" crates/' } $Runs } else { "N/A" }

Write-Output "2. Recursive code search (crates/):"
Write-Output "   WinBelt      : $wbGrep ms"
Write-Output "   Git Bash     : $bashGrep ms"
Write-Output "   PowerShell 5 : $ps5Grep ms"

$wbPorts = Measure-MedianMs { & $WinBeltExe ports } $Runs
$netstat = Measure-MedianMs { & netstat.exe -ano } $Runs

Write-Output "3. Listening port radar:"
Write-Output "   WinBelt ports: $wbPorts ms"
Write-Output "   netstat -ano : $netstat ms"

$acDir = Join-Path $env:TEMP 'winbelt_bench_ac'
New-Item -ItemType Directory -Force -Path $acDir | Out-Null
& $WinBeltExe box --kernel --no-net --keep-acl --workspace $acDir 'cmd /c echo ok' | Out-Null
$wbBox = Measure-MedianMs { & $WinBeltExe box --kernel --no-net --keep-acl --workspace $acDir 'cmd /c echo ok' } $Runs
& $WinBeltExe box --revoke-acl --workspace $acDir | Out-Null
Remove-Item $acDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Output "4. Windows Kernel AppContainer Seatbelt (--keep-acl cached repeat):"
Write-Output "   WinBelt box --kernel : $wbBox ms"
