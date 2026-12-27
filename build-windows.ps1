# Build the Windows x64 client, then verify and publish the local EXE installer.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
$originalTarget = $env:CARGO_TARGET_DIR
$originalFlags = $env:RUSTFLAGS
try {
    $triple = ((rustc -vV | Select-String '^host: ').Line -replace '^host: ', '')
    if ($triple -notin 'x86_64-pc-windows-msvc', 'x86_64-pc-windows-gnu') {
        throw "Expected Windows x64 Rust. Detected $triple"
    }
    $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot '.build\target'
    if ($triple -eq 'x86_64-pc-windows-gnu') {
        $env:RUSTFLAGS = '-C link-self-contained=yes'
    }
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

    $output = New-Item -Path (Join-Path $PSScriptRoot 'dist') -ItemType Directory -Force
    if ($triple -eq 'x86_64-pc-windows-gnu') {
        $metadata = cargo metadata --format-version 1 --locked --filter-platform $triple | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
        $loader = $metadata.packages | Where-Object { $_.name -eq 'webview2-com-sys' } | Select-Object -First 1
        $source = Join-Path (Split-Path -Parent $loader.manifest_path) 'x64\WebView2Loader.dll'
        $existing = Join-Path $output.FullName 'WebView2Loader.dll'
        if (!(Test-Path -LiteralPath $existing) -or (Get-FileHash $source).Hash -ne (Get-FileHash $existing).Hash) {
            Copy-Item -LiteralPath $source -Destination $output.FullName -Force
        }
    }
    Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR 'release\ReefSSH.exe') -Destination $output.FullName -Force
    Copy-Item -LiteralPath 'LICENSE','THIRD-PARTY-NOTICES.txt' -Destination $output.FullName -Force
    Write-Output "Built $($output.FullName)\ReefSSH.exe"
    & "$PSScriptRoot\packaging\windows\package.ps1" -WithLoader:($triple -eq 'x86_64-pc-windows-gnu')
} finally {
    $env:CARGO_TARGET_DIR = $originalTarget
    $env:RUSTFLAGS = $originalFlags
    Pop-Location
}
