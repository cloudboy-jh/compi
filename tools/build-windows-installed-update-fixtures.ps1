[CmdletBinding()]
param(
    [string]$OutputDirectory = 'target/installed-update-fixtures',
    [string]$ProductTargetDir = 'target/installer/product'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$projectRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$manifest = [IO.File]::ReadAllText((Join-Path $projectRoot 'Cargo.toml'))
$versionMatch = [regex]::Match($manifest, '(?ms)^\[workspace\.package\]\s*\r?\nversion = "(\d+\.\d+\.\d+)"')
if (-not $versionMatch.Success) { throw 'Cannot read exact workspace baseline version' }
$version = $versionMatch.Groups[1].Value
$parsed = [version]$version
$futureVersion = "$($parsed.Major).$($parsed.Minor).$($parsed.Build + 1)"
$staleVersion = '0.0.0'

$build = (Resolve-Path -LiteralPath (Join-Path $projectRoot $ProductTargetDir) -ErrorAction SilentlyContinue)
if (-not $build) {
    $build = Join-Path $projectRoot $ProductTargetDir
    New-Item -ItemType Directory -Path $build -Force | Out-Null
    $build = (Resolve-Path -LiteralPath $build).Path
}

$output = (Resolve-Path -LiteralPath $OutputDirectory -ErrorAction SilentlyContinue)
if (-not $output) {
    $output = Join-Path $projectRoot $OutputDirectory
    New-Item -ItemType Directory -Path $output -Force | Out-Null
    $output = (Resolve-Path -LiteralPath $output).Path
} else {
    $output = $output.Path
}

$scaffold = Join-Path $env:RUNNER_TEMP ('compi-installed-fixture-build-' + [guid]::NewGuid().ToString('N'))
$source = Join-Path $scaffold 'source'
$privateKey = Join-Path $output 'disposable-ed25519.key'
$utf8 = [Text.UTF8Encoding]::new($false)
$buildLog = Join-Path $output 'build'
New-Item -ItemType Directory -Path $buildLog, $source -Force | Out-Null

function Invoke-Cargo([string[]]$Arguments, [string]$Label) {
    & cargo @Arguments 2>&1 | Tee-Object -FilePath (Join-Path $buildLog "$Label.log") | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Cargo fixture build failed: $Label ($LASTEXITCODE)" }
}

function Build-Generation([string]$Generation, [string[]]$Targets, [string]$Label) {
    $updated = $manifest.Remove($versionMatch.Groups[1].Index, $version.Length).Insert($versionMatch.Groups[1].Index, $Generation)
    [IO.File]::WriteAllText((Join-Path $source 'Cargo.toml'), $updated, $utf8)
    Push-Location $source
    try {
        Invoke-Cargo -Arguments (@('build', '--release', '--offline') + $Targets) -Label $Label
    } finally { Pop-Location }
}

if (-not $env:GPUI_FXC_PATH) {
    $sdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $fxc = Get-ChildItem -Path $sdkRoot -Filter fxc.exe -File -Recurse |
        Where-Object { $_.FullName -match '\\x64\\fxc\.exe$' } |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1
    if (-not $fxc) { throw "fxc.exe was not found below $sdkRoot" }
    $env:GPUI_FXC_PATH = $fxc.FullName
}

foreach ($name in @('Cargo.toml', 'Cargo.lock', 'LICENSE', 'crates', 'vendor', 'assets', 'docs', '.cargo')) {
    Copy-Item -LiteralPath (Join-Path $projectRoot $name) -Destination $source -Recurse
}
New-Item -ItemType Directory -Path (Join-Path $source 'tools'), (Join-Path $source 'installer'), (Join-Path $source 'target\conpty-runtime') -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $projectRoot 'tools\compi-dev') -Destination (Join-Path $source 'tools') -Recurse
Copy-Item -LiteralPath (Join-Path $projectRoot 'installer\bootstrapper') -Destination (Join-Path $source 'installer') -Recurse
if (Test-Path -LiteralPath (Join-Path $projectRoot 'target\conpty-runtime\x64')) {
    Copy-Item -LiteralPath (Join-Path $projectRoot 'target\conpty-runtime\x64') -Destination (Join-Path $source 'target\conpty-runtime') -Recurse
}

$originalTarget = $env:CARGO_TARGET_DIR
$originalKey = $env:COMPI_UPDATE_PUBLIC_KEY
$env:CARGO_TARGET_DIR = $build
Push-Location $source
try {
    Invoke-Cargo -Arguments @('build', '--release', '--locked', '-p', 'compi-update', '--bin', 'compi-release-metadata') -Label 'build-keygen'
    $signer = Join-Path $build 'release\compi-release-metadata.exe'
    $publicKey = (& $signer keygen --private-key $privateKey | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or [Convert]::FromBase64String($publicKey).Length -ne 32) { throw 'Disposable key generation failed' }
    $env:COMPI_UPDATE_PUBLIC_KEY = $publicKey
    $products = @('-p', 'compi-client', '-p', 'compi-daemon', '-p', 'compi-update', '--bins')
    Invoke-Cargo -Arguments (@('build', '--release', '--locked') + $products + @('--example', 'compi-probe', '--example', 'compi-update-smoke')) -Label 'build-fixture-baseline'
} finally { Pop-Location }

$bin = Join-Path $build 'release'
$baselineDaemon = Join-Path $output 'baseline-daemon.exe'
Copy-Item -LiteralPath (Join-Path $bin 'compi-daemon.exe') -Destination $baselineDaemon

$protocol = & python (Join-Path $PSScriptRoot 'release_protocol.py') (Join-Path $bin 'compi-daemon.exe')
if ($LASTEXITCODE -ne 0) { throw 'Fixture baseline daemon protocol verification failed' }

Build-Generation $staleVersion @('-p', 'compi-daemon', '--bin', 'compi-daemon') 'build-stale-service'
$staleGeneration = Join-Path $output 'stale-generation'
New-Item -ItemType Directory -Path $staleGeneration -Force | Out-Null
foreach ($name in @('compi-daemon.exe', 'conpty.dll', 'OpenConsole.exe', 'ConPTY-LICENSE.txt')) {
    Copy-Item -LiteralPath (Join-Path $bin $name) -Destination $staleGeneration
}

Build-Generation $futureVersion $products 'build-fixture-future'
$futureProtocol = & python (Join-Path $PSScriptRoot 'release_protocol.py') (Join-Path $bin 'compi-daemon.exe')
if ($LASTEXITCODE -ne 0 -or $futureProtocol -ne $protocol) { throw 'Incompatible candidate daemon protocol' }

$releaseOut = Join-Path $output 'release'
if (Test-Path -LiteralPath $releaseOut) { Remove-Item -LiteralPath $releaseOut -Recurse -Force }
Copy-Item -LiteralPath $bin -Destination $releaseOut -Recurse

$manifestPath = Join-Path $output 'manifest.json'
[IO.File]::WriteAllText($manifestPath, (@{
    schema              = 1
    workspace_version   = $version
    future_version      = $futureVersion
    stale_version       = $staleVersion
    fixture_public_key  = $publicKey
    daemon_protocol     = $protocol
    product_target_dir  = $ProductTargetDir
} | ConvertTo-Json -Depth 5), $utf8)

$env:COMPI_UPDATE_PUBLIC_KEY = $originalKey
$env:CARGO_TARGET_DIR = $originalTarget
if (Test-Path -LiteralPath $scaffold) { Remove-Item -LiteralPath $scaffold -Recurse -Force }

Write-Host "Built installed-update fixtures under $output (protocol $protocol, future $futureVersion)"