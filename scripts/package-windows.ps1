[CmdletBinding()]
param([switch]$SkipNpmInstall)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$desktop = Join-Path $root 'desktop'
$target = 'x86_64-pc-windows-msvc'
$artifacts = Join-Path $root 'target/dist'
$staging = Join-Path $root 'desktop/src-tauri/binaries'
$npm = (Get-Command npm.cmd -ErrorAction Stop).Source

function Check-Exit([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "$Step failed with exit code $LASTEXITCODE." }
}

Push-Location $root
try {
    cargo build --locked --release --target $target -p uiaui-cli
    Check-Exit 'CLI build'
    $cli = Join-Path $root "target/$target/release/uiaui.exe"
    New-Item -ItemType Directory -Force -Path $staging, $artifacts | Out-Null
    Copy-Item -LiteralPath $cli -Destination (Join-Path $staging 'uiaui.exe') -Force
    Compress-Archive -LiteralPath $cli -DestinationPath (Join-Path $artifacts 'uiaui-cli-windows-x64.zip') -Force

    $override = Join-Path $staging 'package.conf.json'
    $hooks = Join-Path $desktop 'src-tauri/installer/optional-cli.nsh'
    $config = @{ bundle = @{ windows = @{ nsis = @{ installerHooks = $hooks } } } } | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText($override, $config)
    Push-Location $desktop
    try {
        if (-not $SkipNpmInstall) {
            & $npm ci --no-audit --no-fund
            Check-Exit 'Desktop dependency installation'
        }
        & $npm run tauri -- build --target $target --bundles nsis --config $override -- --locked
        Check-Exit 'Desktop installer build'
    } finally {
        Pop-Location
    }

    $output = Join-Path $root "target/$target/release/bundle/nsis"
    $version = (Get-Content -Raw -LiteralPath (Join-Path $desktop 'src-tauri/tauri.conf.json') | ConvertFrom-Json).version
    $installer = Get-ChildItem -LiteralPath $output -Filter "*_$($version)_x64-setup.exe" | Select-Object -First 1
    if (-not $installer) { throw 'The Tauri NSIS installer was not produced.' }
    Copy-Item -LiteralPath $installer.FullName -Destination (Join-Path $artifacts 'uiaui-desktop-windows-x64-setup.exe') -Force
    Get-ChildItem -LiteralPath $artifacts -File | Select-Object Name, Length, FullName
} finally {
    Pop-Location
}
