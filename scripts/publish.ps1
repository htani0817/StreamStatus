param(
    # dev.twitch.tv で登録した Client ID。省略すると rust/src/twitch.rs の BUILTIN_CLIENT_ID を使う
    [string]$ClientId = $env:STREAMSTATUS_CLIENT_ID
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$projectRoot = Split-Path -Parent $PSScriptRoot
$rustDir = Join-Path $projectRoot 'rust'
$artifacts = Join-Path $projectRoot 'artifacts'

# ビルドの中間ファイルは大きくなるので、Google ドライブで同期しない場所に置く
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'cargo-target\streamstatus-rust'
if ($ClientId) {
    $env:STREAMSTATUS_CLIENT_ID = $ClientId
}

# 版は Cargo.toml の [package] の version から読む
$cargoToml = Get-Content -LiteralPath (Join-Path $rustDir 'Cargo.toml') -Raw
$match = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $match.Success) {
    throw 'Cargo.toml から version を読めませんでした'
}
$version = $match.Groups[1].Value

Push-Location $rustDir
try {
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build が失敗しました (終了コード $LASTEXITCODE)"
    }
}
finally {
    Pop-Location
}

$exe = Join-Path $env:CARGO_TARGET_DIR 'release\StreamStatus.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "StreamStatus.exe が見つかりません: $exe"
}

New-Item -ItemType Directory -Force $artifacts | Out-Null
$releaseExe = Join-Path $artifacts "StreamStatus-v$version.exe"
Copy-Item -LiteralPath $exe -Destination $releaseExe -Force

$sizeMiB = [Math]::Round((Get-Item -LiteralPath $releaseExe).Length / 1MB, 2)
Write-Host "配布用: $releaseExe ($sizeMiB MiB)"
$builtinEmpty = Select-String -LiteralPath (Join-Path $rustDir 'src\twitch.rs') -Pattern 'BUILTIN_CLIENT_ID: &str = "";' -Quiet
if (-not $ClientId -and $builtinEmpty) {
    Write-Host '注意: Client ID が入っていません。ログインできない exe になります'
}
