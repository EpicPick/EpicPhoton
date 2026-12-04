# Builds the files of a GitHub release of EpicPhoton (ADR-007, licenses/RAWLER.md):
#   EpicPhoton-v<version>-windows-x64.zip   programs, READMEs, licences and third-party notices
#   EpicPhoton-v<version>-source.zip        complete source of <Ref> (git archive, without docs/ pictures)
#   rawler-<version>-source.tar.gz          the Rawler crate as linked, checked against Cargo.lock
#   SHA256SUMS.txt                          every file of the archive and the three files above
#
# The programs are built from the extracted source archive itself, so the source shipped is
# exactly the source of the executables. -Binaries reuses executables already built from <Ref>
# (to repackage a published release); their SHA-256 are then checked against -ExpectSums.
#
#   powershell -File scripts\release.ps1 -Ref v0.1.1
#   powershell -File scripts\release.ps1 -Ref v0.1.1 -Binaries <dir> -ExpectSums <SHA256SUMS.txt>
param(
    [string]$Ref = "HEAD",
    [string]$Out = "datasets\release",
    [string]$Binaries = "",
    [string]$ExpectSums = ""
)
$ErrorActionPreference = "Stop"
$repo = (Resolve-Path "$PSScriptRoot\..").Path
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Invoke-Checked([string]$what, [scriptblock]$block) {
    & $block
    if ($LASTEXITCODE -ne 0) { throw "$what failed (exit code $LASTEXITCODE)" }
}
function Get-Sha([string]$path) { (Get-FileHash -Algorithm SHA256 $path).Hash.ToLower() }

$cargoToml = (git -C $repo show "${Ref}:Cargo.toml") -join "`n"
if ($cargoToml -notmatch '(?ms)\[workspace\.package\].*?^version = "([^"]+)"') { throw "no workspace version in $Ref" }
$version = $Matches[1]
$name = "EpicPhoton-v$version"
$dest = Join-Path $repo "$Out\v$version"
if (Test-Path $dest) { throw "$dest exists: remove it first (nothing is overwritten)" }
New-Item -ItemType Directory $dest | Out-Null
Write-Host "EpicPhoton $version from $Ref -> $dest"

# 1. Complete source of the release: every tracked file except the pictures under docs/
#    (screenshots and comparisons, ~170 MB, not needed to build; they stay in the repository).
#    The build below runs on this archive, so it proves nothing needed was left out.
$srcZip = "$dest\$name-source.zip"
$noDocPictures = ":(exclude,glob)docs/**/*.png", ":(exclude,glob)docs/**/*.jpg"
Invoke-Checked "git archive" { git -C $repo archive --format=zip --prefix="$name/" -o $srcZip $Ref -- . $noDocPictures }
Expand-Archive $srcZip "$dest\build"
$src = "$dest\build\$name"

# 2. Licence policy and third-party notices, on that source's Cargo.lock. The policy files come
#    from this checkout so that releases made before they existed can be repackaged.
$about = "$repo\licenses\about.toml"
$deny = "$repo\deny.toml"
Invoke-Checked "cargo deny" { cargo deny --offline --manifest-path "$src\Cargo.toml" --config $deny check licenses }
$notices = "$dest\THIRD-PARTY-LICENSES.txt"
Invoke-Checked "cargo about" { cargo about generate --offline --locked -m "$src\Cargo.toml" -c $about "$repo\licenses\third-party.hbs" -o $notices }

# 3. Rawler's source as linked: the registry package, whose checksum Cargo.lock records.
$lock = Get-Content -Raw "$src\Cargo.lock"
if ($lock -notmatch '(?s)name = "rawler"\r?\nversion = "([^"]+)"\r?\nsource = "registry\+[^"]+"\r?\nchecksum = "([0-9a-f]{64})"') { throw "rawler not found in Cargo.lock" }
$rawlerVersion = $Matches[1]; $rawlerSum = $Matches[2]
Invoke-Checked "cargo fetch" { cargo fetch --locked --manifest-path "$src\Cargo.toml" }
$crate = Get-ChildItem "$env:USERPROFILE\.cargo\registry\cache\*\rawler-$rawlerVersion.crate" | Select-Object -First 1
if (-not $crate) { throw "rawler-$rawlerVersion.crate not in the cargo cache" }
if ((Get-Sha $crate.FullName) -ne $rawlerSum) { throw "rawler-$rawlerVersion.crate does not match Cargo.lock" }
$rawlerOut = "$dest\rawler-$rawlerVersion-source.tar.gz"
Copy-Item $crate.FullName $rawlerOut

# 4. Programs: built from the extracted source, or given and checked.
if ($Binaries -eq "") {
    $env:CARGO_TARGET_DIR = "$dest\target"
    Invoke-Checked "cargo build" { cargo build --release --locked --manifest-path "$src\Cargo.toml" -p epicphoton-cli -p epicphoton-desktop }
    Remove-Item Env:CARGO_TARGET_DIR
    $Binaries = "$dest\target\release"
} elseif ($ExpectSums -ne "") {
    $expected = @{}
    foreach ($line in Get-Content $ExpectSums) { $p = $line -split '\s+', 2; $expected[$p[1]] = $p[0] }
    foreach ($exe in "epicphoton.exe", "epicphoton-studio.exe") {
        if ((Get-Sha "$Binaries\$exe") -ne $expected[$exe]) { throw "$exe differs from $ExpectSums" }
    }
} else { throw "-Binaries needs -ExpectSums (the published SHA256SUMS.txt)" }

# 5. Archive.
$pkg = "$dest\pkg"
New-Item -ItemType Directory $pkg | Out-Null
Copy-Item "$Binaries\epicphoton-studio.exe", "$Binaries\epicphoton.exe", "$src\README.md", "$src\README.fr.md" $pkg
Copy-Item "$src\assets\gaia\NOTICE.md" "$pkg\GAIA-NOTICE.md"
Copy-Item "$repo\LICENSE-MIT", "$repo\LICENSE-APACHE", "$repo\licenses\LGPL-2.1.txt", "$repo\licenses\RAWLER.md", $notices $pkg
$zip = "$dest\$name-windows-x64.zip"
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($pkg, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)

$lines = @()
foreach ($f in Get-ChildItem $pkg | Sort-Object Name) { $lines += "$(Get-Sha $f.FullName)  $($f.Name)" }
foreach ($f in $zip, $srcZip, $rawlerOut) { $lines += "$(Get-Sha $f)  $(Split-Path -Leaf $f)" }
[IO.File]::WriteAllText("$dest\SHA256SUMS.txt", ($lines -join "`n") + "`n", $utf8)
Remove-Item -Recurse -Force "$dest\build"
Write-Host "Release files:"
Get-ChildItem $dest -File | ForEach-Object { "  {0,-45} {1,12:N0} B" -f $_.Name, $_.Length }
