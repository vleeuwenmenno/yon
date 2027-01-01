# Installs yon for this user only. Run it again to update.
# It installs only what the release workflow of yon made from the tag of that version: GitHub
# signs a statement about that (provenance.json), and the GitHub CLI checks it.
param(
    [string]$Version, # such as 0.5.0; the newest one if it is not given
    [string]$From # a folder that has the files of that version already, so nothing is downloaded
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # it makes downloads slow
$repo = 'vleeuwenmenno/yon'

# Nobody can have checked a script that comes straight from the network.
if (-not $PSCommandPath) { throw "Save this script and check it before you run it: https://github.com/$repo#install" }
$gh = Get-Command gh -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $gh) { throw 'This needs the GitHub CLI, to check who made the download. Run: winget install --id GitHub.cli --exact. Then open a new window' }

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
if (-not $Version) {
    if ($From) { throw '-From needs -Version' }
    # The newest one, also if it is a pre-release.
    $releases = Invoke-RestMethod -UseBasicParsing "https://api.github.com/repos/$repo/releases?per_page=10"
    $release = $releases | Where-Object { $_.assets.name -like "yon-*-windows-$arch.zip" } | Select-Object -First 1
    if (-not $release) { throw 'There is no release for Windows' }
    $Version = $release.tag_name -replace '^v'
}
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?\z') { throw "This is not a version: $Version" }
$zip = "yon-$Version-windows-$arch.zip"

$temp = Join-Path $env:TEMP ("yon-install-" + [guid]::NewGuid().ToString())
New-Item -ItemType Directory $temp | Out-Null
try {
    foreach ($file in $zip, 'provenance.json') {
        if ($From) { Copy-Item -LiteralPath (Join-Path $From $file) "$temp\$file" }
        else { Invoke-WebRequest -UseBasicParsing "https://github.com/$repo/releases/download/v$Version/$file" -OutFile "$temp\$file" }
    }
    # The tag is part of the identity, so an older version under a newer name is refused too.
    & $gh attestation verify "$temp\$zip" --bundle "$temp\provenance.json" --hostname github.com --repo $repo `
        --cert-identity "https://github.com/$repo/.github/workflows/release.yml@refs/tags/v$Version" --deny-self-hosted-runners
    if ($LASTEXITCODE -ne 0) { throw "Nothing is installed: GitHub does not confirm that $zip comes from $repo" }

    Expand-Archive -Force "$temp\$zip" "$temp\yon"
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\yon'
    New-Item -ItemType Directory -Force $dir | Out-Null
    # A program that runs cannot be replaced, but it can be renamed.
    Get-ChildItem "$dir\*.old" | Remove-Item -Force -ErrorAction SilentlyContinue
    foreach ($file in Get-ChildItem "$temp\yon\*.exe") {
        $place = Join-Path $dir $file.Name
        if (Test-Path $place) { Move-Item -Force $place "$place.$PID.old" }
        Move-Item -Force $file.FullName $place
    }
} finally {
    Remove-Item -Recurse -Force $temp
}
$path = [Environment]::GetEnvironmentVariable('Path', 'User')
if (";$path;" -notlike "*;$dir;*") { [Environment]::SetEnvironmentVariable('Path', "$path;$dir".Trim(';'), 'User') }
if (";$env:Path;" -notlike "*;$dir;*") { $env:Path += ";$dir" }
& "$dir\yon.exe" --version
Write-Host "Installed in $dir. Open a new window and start with: yon --help"
if (Get-Service yond -ErrorAction SilentlyContinue) { Write-Host 'To update the yon server too, run as administrator: yond --install' }
