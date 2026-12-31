# Installs the newest yon for this user only. Run it again to update.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # it makes downloads slow
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
    # The newest one, also if it is a pre-release.
    $releases = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/vleeuwenmenno/yon/releases?per_page=10'
    $release = $releases | Where-Object { $_.assets.name -like "yon-*-windows-$arch.zip" } | Select-Object -First 1
    if (-not $release) { throw 'There is no release for Windows' }
    $zip = $release.assets | Where-Object { $_.name -like "yon-*-windows-$arch.zip" } | Select-Object -First 1
    $sums = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS' }

    $temp = Join-Path $env:TEMP "yon-install-$PID"
    New-Item -ItemType Directory -Force $temp | Out-Null
    try {
        Invoke-WebRequest -UseBasicParsing $zip.browser_download_url -OutFile "$temp\yon.zip"
        Invoke-WebRequest -UseBasicParsing $sums.browser_download_url -OutFile "$temp\sums"
        $line = Get-Content "$temp\sums" | Where-Object { $_ -like "*$($zip.name)" }
        if (-not $line -or ($line -split ' ')[0] -ne (Get-FileHash "$temp\yon.zip").Hash) { throw 'The download is damaged' }
        Expand-Archive -Force "$temp\yon.zip" "$temp\yon"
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
    Write-Host "Installed in $dir. Start with: yon --help"
    if (Get-Service yond -ErrorAction SilentlyContinue) { Write-Host 'To update the yon server too, run as administrator: yond --install' }
}
