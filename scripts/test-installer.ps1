# Run the real installer with local fixtures. Stop at extraction before any install or PATH changes.
$ErrorActionPreference = 'Stop'
$zipName = 'winbelt-test-x86_64-pc-windows-msvc.zip'
function Invoke-RestMethod {
    $assets = @(@{name=$zipName; browser_download_url='zip'})
    if ($case -ne 'missing') {
        $assets += @{name='SHA256SUMS.txt'; browser_download_url='sums'}
    }
    @{tag_name='test'; assets=$assets}
}

function Invoke-WebRequest {
    param($Uri, $OutFile, [switch]$UseBasicParsing, $Headers)
    if ($Uri -eq 'zip') {
        [IO.File]::WriteAllBytes($OutFile, [byte[]](1,2,3))
        return
    }
    $hash = (Get-FileHash (Join-Path (Split-Path $OutFile) $zipName) -Algorithm SHA256).Hash
    $line = "$hash  $zipName"
    $lines = switch ($case) {
        'wrong-name' { "$line.bak" }
        'duplicate' { $line; $line }
        'malformed' { "bad  $zipName" }
        'mismatch' { ('0' * 64) + "  $zipName" }
        'valid' { $line }
    }
    Set-Content -LiteralPath $OutFile -Value $lines -Encoding ascii
}

function Expand-Archive { throw 'verified fixture reached extraction' }

foreach ($case in 'missing','wrong-name','duplicate','malformed','mismatch','valid') {
    $expected = switch ($case) {
        'valid' { 'verified fixture reached extraction' }
        'mismatch' { 'SHA256 mismatch' }
        'missing' { 'Expected one SHA256SUMS.txt' }
        default { 'Expected one SHA256 entry' }
    }
    try {
        & (Join-Path $PSScriptRoot '..\install.ps1') 6>$null
        throw 'unexpected installer completion'
    } catch {
        if (-not $_.Exception.Message.StartsWith($expected)) { throw }
    }
    Write-Output "PASS $case"
}
