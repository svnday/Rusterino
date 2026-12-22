# Builds the installer and the portable zip for the Rust rebuild, from a
# folder `ChatterinoRust` holding rusterino.exe. Ported from
# build-installer.ps1: a tagged release (rust-v*) writes an empty `modes`
# file, anything else is a nightly.

if (-not (Test-Path -PathType Container ChatterinoRust)) {
    Write-Error "Couldn't find a folder called 'ChatterinoRust' in the current directory.";
    exit 1
}

$version = (Select-String -Path "$PSScriptRoot\..\Cargo.toml" -Pattern '^version = "(.+)"' |
    Select-Object -First 1).Matches.Groups[1].Value;

# In CI the triggering ref decides (a nightly build of a commit that also
# carries a release tag stays a nightly); locally, a rust-v* tag on HEAD.
if ($Env:GITHUB_REF) {
    $isTagged = $Env:GITHUB_REF -like 'refs/tags/rust-v*';
}
else {
    $OldErrorActionPref = $ErrorActionPreference;
    $ErrorActionPreference = 'Continue';
    git describe --tags --exact-match --match 'rust-v*' *> $null;
    $isTagged = $?;
    $ErrorActionPreference = $OldErrorActionPref;
}

$defines = $null;
if ($isTagged) {
    Write-Output "" | Out-File ChatterinoRust/modes -Encoding ASCII;
    $baseName = "Rusterino";
}
else {
    Write-Output nightly | Out-File ChatterinoRust/modes -Encoding ASCII;
    $defines = "/DIS_NIGHTLY=1";
    $baseName = "Rusterino.Nightly";
}
# A separate rolling test release (the gpui-prebeta workflow): its own
# asset names and its own tag in update.json.
if ($Env:RUSTERINO_BASE_NAME) { $baseName = $Env:RUSTERINO_BASE_NAME }

# Portable: the same files, with `portable` in `modes` (common/Modes.cpp).
$portable = "ChatterinoRust-portable";
if (Test-Path $portable) { Remove-Item -Recurse -Force $portable }
Copy-Item -Recurse ChatterinoRust $portable;
Add-Content -Path "$portable/modes" -Value "portable" -Encoding ASCII;
Compress-Archive -Force -Path "$portable\*" -DestinationPath "$baseName.Portable.zip";

ISCC `
    /DWORKING_DIR="$($pwd.Path)\" `
    /DINSTALLER_BASE_NAME="$baseName.Installer" `
    /DMyAppVersion="$version" `
    $defines `
    /O. `
    "$PSScriptRoot\chatterino-rust-installer.iss";
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# update.json: what the app's updater (crates/chatterino-session/src/updates.rs)
# reads from the release, `releases/latest/download/update.json` for stable
# and `releases/download/nightly/update.json` for beta.
$repo = if ($Env:GITHUB_REPOSITORY) { $Env:GITHUB_REPOSITORY } else { "svnday/rusterino" };
$tag = if ($isTagged) {
    if ($Env:GITHUB_REF_NAME) { $Env:GITHUB_REF_NAME } else { git describe --tags --exact-match --match 'rust-v*' }
}
elseif ($Env:RUSTERINO_BETA_TAG) { $Env:RUSTERINO_BETA_TAG }
else { "nightly" };
$download = "https://github.com/$repo/releases/download/$tag";
$commit = (git rev-parse HEAD).Trim();
$commitTime = [int64](git log -1 --format=%ct HEAD).Trim();
[ordered]@{
    version       = $version
    commit        = $commit
    commit_time   = $commitTime
    nightly       = -not $isTagged
    installer_url = "$download/$baseName.Installer.exe"
    portable_url  = "$download/$baseName.Portable.zip"
} | ConvertTo-Json | Out-File update.json -Encoding utf8NoBOM;
Get-Content update.json;

if ($Env:GITHUB_OUTPUT) {
    "BASE_NAME=$baseName" >> "$Env:GITHUB_OUTPUT"
}
