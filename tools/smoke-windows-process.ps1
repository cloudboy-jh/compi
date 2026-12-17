# Keep native stdout/stderr on disk even if the runner interrupts the smoke step.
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
        # A child may inherit the streams. Never follow a timed wait with an
        # unbounded WaitForExit() waiting for descendants to close their handles.
        if (-not $process.WaitForExit($Seconds * 1000)) {
            $process.Kill()
            $process.WaitForExit(5000) | Out-Null
            throw "$Label exceeded $Seconds seconds; inspect $stdout and $stderr"
        }
        if ($process.ExitCode -notin $ExpectedExitCodes) {
            $detail = Get-Content -LiteralPath $stderr -Tail 10
            throw "$Label failed ($($process.ExitCode)); inspect $stdout and $stderr`: $detail"
        }
    } finally { $process.Dispose() }
}
