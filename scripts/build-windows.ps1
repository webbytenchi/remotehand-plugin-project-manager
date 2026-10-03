$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Manifest = Join-Path $Root "Cargo.toml"
$Exe = Join-Path $Root "target\release\remotehand-project-manager.exe"
$Package = Join-Path $Root "dist\remotehand.project-manager"
$PackageExeDir = Join-Path $Package "bin\windows-x86_64"
$PackageAssetsDir = Join-Path $Package "assets"

if (Test-Path $Package) {
    Remove-Item -Recurse -Force $Package
}

cargo build --manifest-path $Manifest --release

New-Item -ItemType Directory -Force -Path $PackageExeDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Package "ui") | Out-Null
New-Item -ItemType Directory -Force -Path $PackageAssetsDir | Out-Null

Copy-Item -Force (Join-Path $Root "plugin.json") (Join-Path $Package "plugin.json")
Copy-Item -Force (Join-Path $Root "ui\index.html") (Join-Path $Package "ui\index.html")
Copy-Item -Force (Join-Path $Root "assets\*") $PackageAssetsDir
Copy-Item -Force $Exe (Join-Path $PackageExeDir "remotehand-project-manager.exe")

Write-Host "Built Project Manager plugin package:"
Write-Host $Package
