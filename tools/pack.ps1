<#
.SYNOPSIS
    Builds Nookery's setup file and the release's other files into dist\<version>\. Uploads
    nothing.

.DESCRIPTION
    1. Refuses a working tree with changes (unless -Dirty, for a trial build) and a -Version
       that isn't Cargo.toml's.
    2. Runs every test: cargo test --workspace --locked.
    3. Builds nookery.exe (release), then nookery-ui.exe with the setup feature and
       NOOKERY_PAYLOAD naming that nookery.exe, so the setup file carries it. With -Sign,
       nookery.exe is signed before it's embedded and nookery-ui.exe after.
    4. Writes dist\<version>\:
         Nookery-Setup-<version>.exe   the setup file (nookery-ui.exe, renamed)
         nookery-feed.json             the update feed: version, URL, SHA-256, size, notes
         SHA256SUMS.txt                the files' SHA-256s
         THIRD-PARTY-NOTICES.txt
         release-notes.md              the GitHub release's notes
         symbols\                      the PDBs: kept, never uploaded

    The feed's URL is <FeedBase>/Nookery-Setup-<version>.exe. FeedBase is the GitHub release
    tagged v<version>: https://github.com/kynforge/nookery/releases/download/v<version>.
    The app reads the feed from .../releases/latest/download/nookery-feed.json, so the
    release's assets must be the setup file and nookery-feed.json, under those names.

.EXAMPLE
    tools\pack.ps1 -Version 1.0.0-rc.1 -Dirty
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Version,
    # Signs both exes with signtool and the certificate named by -CertThumbprint.
    [switch] $Sign,
    # Allows a working tree with changes: a trial build, never a release.
    [switch] $Dirty,
    # Defaults to the GitHub release tagged v<version>.
    [string] $FeedBase = "",
    # Up to three lines of at most 120 characters, for the feed and About.
    [string[]] $Notes = @(),
    [string] $CertThumbprint = "",
    [string] $TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
$utf8 = New-Object System.Text.UTF8Encoding $false
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }

function Invoke-Checked([string] $what, [scriptblock] $command) {
    & $command
    if ($LASTEXITCODE -ne 0) { throw "$what failed (exit $LASTEXITCODE)." }
}

function Set-Signature([string] $file) {
    Invoke-Checked "Signing $(Split-Path -Leaf $file)" {
        signtool sign /sha1 $CertThumbprint /fd SHA256 /tr $TimestampUrl /td SHA256 $file
    }
}

Push-Location $root
try {
    if (-not $Dirty) {
        $changes = git status --porcelain
        if ($LASTEXITCODE -ne 0) { throw "git status failed." }
        if ($changes) { throw "The working tree has changes. Commit them, or pass -Dirty for a trial build." }
    }
    $toml = Get-Content -Raw Cargo.toml
    if ($toml -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        throw "Cargo.toml has no workspace version."
    }
    if ($Version -ne $Matches[1]) { throw "-Version $Version isn't Cargo.toml's version, $($Matches[1])." }
    if ($Sign -and -not $CertThumbprint) { throw "-Sign needs -CertThumbprint." }
    if ($Notes.Count -gt 3 -or ($Notes | Where-Object { $_.Length -gt 120 })) {
        throw "-Notes takes up to three lines of at most 120 characters."
    }
    $dist = Join-Path $root "dist\$Version"
    if (Test-Path $dist) { throw "dist\$Version is there already. Delete it first." }

    Invoke-Checked "The tests" { cargo test --workspace --locked }

    Invoke-Checked "Building nookery.exe" { cargo build --release --locked -p nookery }
    $nookery = Join-Path $target "release\nookery.exe"
    if ($Sign) { Set-Signature $nookery }

    $env:NOOKERY_PAYLOAD = $nookery
    try {
        Invoke-Checked "Building the setup file" {
            cargo build --release --locked -p nookery-ui --features setup
        }
    } finally {
        Remove-Item Env:NOOKERY_PAYLOAD
    }
    $ui = Join-Path $target "release\nookery-ui.exe"
    if ($Sign) { Set-Signature $ui }

    New-Item -ItemType Directory -Path $dist, (Join-Path $dist "symbols") | Out-Null
    $setupName = "Nookery-Setup-$Version.exe"
    $setupFile = Join-Path $dist $setupName
    Copy-Item $ui $setupFile
    $notices = Join-Path $root "THIRD-PARTY-NOTICES.txt"
    if (Test-Path $notices) {
        Copy-Item $notices $dist
    } else {
        Write-Warning "THIRD-PARTY-NOTICES.txt isn't generated yet: an empty one goes in dist."
        [System.IO.File]::WriteAllText((Join-Path $dist "THIRD-PARTY-NOTICES.txt"), "", $utf8)
    }
    foreach ($pdb in "nookery.pdb", "nookery_ui.pdb") {
        $path = Join-Path $target "release\$pdb"
        if (Test-Path $path) { Copy-Item $path (Join-Path $dist "symbols") }
        else { Write-Warning "No $pdb to keep." }
    }

    $hash = (Get-FileHash -Algorithm SHA256 $setupFile).Hash.ToLowerInvariant()
    $size = (Get-Item $setupFile).Length
    if (-not $FeedBase) { $FeedBase = "https://github.com/kynforge/nookery/releases/download/v$Version" }
    $url = "$($FeedBase.TrimEnd('/'))/$setupName"
    $feed = [ordered]@{
        Version = $Version
        Url     = $url
        Sha256  = $hash
        Size    = $size
        Notes   = @($Notes)
    }
    [System.IO.File]::WriteAllText((Join-Path $dist "nookery-feed.json"), ($feed | ConvertTo-Json), $utf8)

    $what = if ($Notes.Count) { $Notes | ForEach-Object { "- $_" } } else { @("- Fixes and small improvements.") }
    $pre = if ($Version -match '-') {
        @("This is a pre-release, for trying out before 1.0. It updates itself to later releases.", "")
    } else { @() }
    $notes = @(
        "# Nookery $Version",
        "",
        "Nookery keeps your Windows desktop tidy. It gathers desktop icons into nooks: small panels on the desktop that you can name, move, roll up and restyle. Your files stay where they are.",
        ""
    ) + $pre + @(
        "## What's new",
        ""
    ) + $what + @(
        "",
        "## Install",
        "",
        "Download ``$setupName`` below and run it. It installs just for you, with no admin prompt, on Windows 10 or 11 (x64).",
        "",
        "The setup file isn't signed yet, so Windows SmartScreen may say it protected your PC. Choose **More info**, then **Run anyway**.",
        "",
        "To uninstall, open **Settings > Apps > Installed apps**, find Nookery, and choose **Uninstall**. Every icon goes back on your desktop first.",
        "",
        "SHA-256 of the setup file: ``$hash``"
    )
    [System.IO.File]::WriteAllText((Join-Path $dist "release-notes.md"), ($notes -join "`r`n") + "`r`n", $utf8)

    $sums = Get-ChildItem -File $dist | Where-Object Name -ne "SHA256SUMS.txt" | Sort-Object Name |
        ForEach-Object { "$((Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLowerInvariant()) *$($_.Name)" }
    [System.IO.File]::WriteAllText((Join-Path $dist "SHA256SUMS.txt"), ($sums -join "`n") + "`n", $utf8)

    "{0}: {1:N0} bytes ({2:N1} MB), SHA-256 {3}" -f $setupName, $size, ($size / 1MB), $hash
    "Written to dist\$Version\. Nothing was uploaded."
} finally {
    Pop-Location
}
