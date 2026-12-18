# Keep the two streams on disk if a native probe or Setup stalls.
function Invoke-SmokeProcess {
    param(
        [string]$Executable, [string[]]$Arguments, [string]$Directory, [string]$Label,
        [int]$Seconds = 60, [int[]]$ExpectedExitCodes = @(0)
    )
    $stdout = Join-Path $Directory "$Label.out.log"
    $stderr = Join-Path $Directory "$Label.err.log"
    Write-Host "[$([DateTime]::UtcNow.ToString('o'))] $Label"
    $process = Start-Process -FilePath $Executable -ArgumentList $Arguments -PassThru -NoNewWindow `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    try {
        # Descendants may inherit the streams. Don't follow a bounded wait with
        # WaitForExit() waiting indefinitely for those handles to close.
        if (-not $process.WaitForExit($Seconds * 1000)) {
            $process.Kill()
            $process.WaitForExit(5000) | Out-Null
            throw "$Label exceeded $Seconds seconds; inspect $stdout and $stderr"
        }
        if ($process.ExitCode -notin $ExpectedExitCodes) {
            $detail = Get-Content -LiteralPath $stderr -Tail 10
            throw "$Label failed ($($process.ExitCode)); inspect $stdout and ${stderr}: $detail"
        }
    } finally { $process.Dispose() }
}
