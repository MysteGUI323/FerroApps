# Builds the Windows release files of every FerroApp into the "dist" folder:
#   powershell -ExecutionPolicy Bypass -File build-release.ps1
#
# Plain "cargo build --release" leaves this PC's folder paths (and so the Windows
# user name) inside the programs. This script has the compiler replace them, and
# stops if any are left. The Android app is built and signed separately.

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$out = Join-Path $root 'dist'
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }

# Added to each app's own .cargo/config.toml, not used in place of it.
# When several match, the last one wins.
$config = Join-Path ([IO.Path]::GetTempPath()) 'ferroapps-release.toml'
$flags = @(
    "--remap-path-prefix=$($env:USERPROFILE)=home"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$root=FerroApps"
) | ForEach-Object { "'$_'" }
$toml = "[target.x86_64-pc-windows-msvc]`nrustflags = [$($flags -join ', ')]`n"
[IO.File]::WriteAllText($config, $toml)

function Build-App($folder) {
    Write-Host "Building $folder"
    Push-Location (Join-Path $root $folder)
    try {
        # Its own target folder, so normal builds don't start over afterwards.
        cargo build --release --locked --config $config --target-dir target\dist
        if ($LASTEXITCODE -ne 0) { throw "$folder didn't build" }
    } finally {
        Pop-Location
    }
    Join-Path $root "$folder\target\dist\release"
}

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
$null = New-Item -ItemType Directory $out

$calc = Build-App 'FerroCalc'
Copy-Item "$calc\ferrocalc.exe" "$out\FerroCalc.exe"
$doc = Build-App 'FerroDoc'
Copy-Item "$doc\ferrodoc.exe" "$out\FerroDoc.exe"
$note = Build-App 'Notepad alternative'
Copy-Item "$note\ferronote.exe" "$out\Ferronote.exe"
$key = Build-App 'Ferrokey'
Copy-Item "$key\ferrokey.exe", "$key\ferrokey-gui.exe", "$key\ferrokey-host.exe" $out
$cam = Build-App 'FerroCam'
$camFiles = "$cam\FerroCam.exe", "$cam\ferrocam_vcam.dll"

# Look for the user folder in what was built, before anything is zipped.
$user = [regex]::Escape((Split-Path $env:USERPROFILE -Leaf))
$latin1 = [Text.Encoding]::GetEncoding(28591)
foreach ($file in @(Get-ChildItem $out -File | ForEach-Object FullName) + $camFiles) {
    $text = $latin1.GetString([IO.File]::ReadAllBytes($file))
    $left = [regex]::Matches($text, "(?i)users[\\/]+$user\b[ -~]{0,80}")
    if ($left.Count) { throw "$file still holds $($left.Count) paths from this PC, such as $($left[0].Value)" }
}

# Windows' own tar; Compress-Archive can write backslashes into zip names.
$tar = "$env:SystemRoot\System32\tar.exe"
& $tar -a -cf "$out\FerroCam.zip" -C $cam FerroCam.exe ferrocam_vcam.dll
if ($LASTEXITCODE -ne 0) { throw 'FerroCam.zip failed' }
& $tar -a -cf "$out\ferrokey-extension.zip" -C (Join-Path $root 'Ferrokey') extension
if ($LASTEXITCODE -ne 0) { throw 'ferrokey-extension.zip failed' }
Get-ChildItem $out | Get-FileHash | ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)" }
