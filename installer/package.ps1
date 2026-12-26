# Creates the installer and the portable version in target\installer.
# Run "cargo build --release" first. Inno Setup is found on its own or passed as a parameter.
param([string]$Iscc)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$output = Join-Path $root 'target\installer'
$exe = Join-Path $root 'target\release\openapex.exe'
$version = (Get-Item $exe).VersionInfo.ProductVersion.Trim()

if (-not $Iscc) {
    $Iscc = @(
        (Get-Command iscc -ErrorAction SilentlyContinue).Source
        Get-Item "${env:ProgramFiles(x86)}\Inno Setup *\ISCC.exe", "$env:ProgramFiles\Inno Setup *\ISCC.exe" -ErrorAction SilentlyContinue
    ) | Where-Object { $_ } | Select-Object -First 1
    if (-not $Iscc) { throw 'Inno Setup was not found' }
}

if (Test-Path $output) { Remove-Item "$output\OpenApex-*" -Recurse }
& $Iscc /Q (Join-Path $PSScriptRoot 'openapex.iss')
if ($LASTEXITCODE) { throw "Inno Setup failed with code $LASTEXITCODE" }

# The "data" folder is what makes it portable, see Store::default_dir.
$folder = Join-Path $output 'OpenApex'
New-Item -ItemType Directory -Force "$folder\data" | Out-Null
Copy-Item $exe, "$root\LICENSE-MIT", "$root\LICENSE-APACHE" $folder
Set-Content "$folder\data\README.txt" 'OpenApex keeps its settings here. Without this folder it uses %APPDATA%\OpenApex.'
Compress-Archive $folder "$output\OpenApex-$version-portable.zip"
Remove-Item $folder -Recurse
Get-ChildItem "$output\OpenApex-*" | Select-Object Name, Length
