# Builds, signs and publishes a release from this PC, from a clean `main` that matches GitHub's:
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -NotesFile notes.md [-Mandatory] [-DryRun]
#
# Installed copies install a release by themselves only when they are older than the minimum
# version its signed SHA256SUMS.txt names; anyone can still install it from Settings. -Mandatory
# makes this version the minimum. Otherwise the previous tag's minimum carries over (it is kept in
# each tag's message, "minimum-version: X"), so a copy that missed a mandatory release still gets it.
#
# The version is Cargo.toml's. The script runs the tests, builds the release, writes
# SHA256SUMS.txt, signs it with the release key and checks that copies of the previous release
# accept the signature (the keys in that tag's src\update.rs). When this version trusts a different
# key, sign it with the old one (-KeyFile): it hands over, and the next release uses the new key.
# Then it tags the commit and uploads AccountSwitcher-<version>.exe, SHA256SUMS.txt and
# SHA256SUMS.txt.sig to a draft release, checks the draft against the local files, publishes it
# (scripts\release-github.ps1) and finally reads the release back the way the app does, without
# signing in. -DryRun stops before tagging: everything is left in dist\ and nothing is published.
#
# A failed run is safe to repeat: a tag already on this commit is kept (with its minimum version)
# and an unfinished draft is filled again. A published release is never changed.
#
# The release key is ECDSA P-256 (scripts\new-release-key.ps1). Its private half stays on this PC,
# encrypted with a password:
#   "WBK1" | salt (16) | IV (16) | HMAC-SHA256 (32) | AES-256-CBC ciphertext
# with both keys derived from the password by PBKDF2-SHA256 (600,000 rounds). The password is read
# from `<key>.dpapi` (saved for this Windows account) when present, or asked for.
param(
    [string]$NotesFile,
    [string]$KeyFile = (Join-Path $env:USERPROFILE '.accountswitcher\release-key.wbk'),
    [switch]$Mandatory,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
$repo = 'ahizechi/AccountSwitcher'
. (Join-Path $PSScriptRoot 'release-github.ps1')

function Step([string]$text) { Write-Host ''; Write-Host "== $text" }
function Invoke-Git { $out = & git.exe -C $root @args; if ($LASTEXITCODE -ne 0) { throw "git $($args -join ' ') failed" }; $out }
function Invoke-Gh { $out = & gh.exe @args; if ($LASTEXITCODE -ne 0) { throw "gh $($args -join ' ') failed" }; $out }

function Get-KeyPassword {
    $saved = "$KeyFile.dpapi"
    if (Test-Path -LiteralPath $saved -PathType Leaf) {
        return ConvertTo-SecureString ([IO.File]::ReadAllText($saved).Trim())
    }
    return Read-Host 'Release key password' -AsSecureString
}

function Unprotect-ReleaseKey([byte[]]$File, [Security.SecureString]$Password) {
    if ($File.Length -lt 84 -or [Text.Encoding]::ASCII.GetString($File, 0, 4) -ne 'WBK1') {
        throw 'This is not a release key file.'
    }
    $salt = $File[4..19]; $iv = $File[20..35]; $mac = $File[36..67]; $cipher = [byte[]]$File[68..($File.Length - 1)]
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($Password)
    try { $plain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr) }
    finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr) }
    $kdf = New-Object Security.Cryptography.Rfc2898DeriveBytes($plain, [byte[]]$salt, 600000,
        [Security.Cryptography.HashAlgorithmName]::SHA256)
    $plain = $null
    try { $keys = $kdf.GetBytes(64) } finally { $kdf.Dispose() }
    $hmac = New-Object Security.Cryptography.HMACSHA256(, [byte[]]$keys[32..63])
    $expected = $hmac.ComputeHash([byte[]]([Text.Encoding]::ASCII.GetBytes('WBK1') + $salt + $iv + $cipher))
    $diff = 0
    for ($i = 0; $i -lt 32; $i++) { $diff = $diff -bor ($expected[$i] -bxor $mac[$i]) }
    if ($diff -ne 0) { throw 'Wrong password, or the key file is damaged.' }
    $aes = [Security.Cryptography.Aes]::Create()
    $aes.Key = [byte[]]$keys[0..31]; $aes.IV = [byte[]]$iv
    try { , $aes.CreateDecryptor().TransformFinalBlock($cipher, 0, $cipher.Length) }
    finally { $aes.Dispose(); [Array]::Clear($keys, 0, $keys.Length) }
}

function Test-Signature([byte[]]$Data, [byte[]]$Signature, [string]$PublicKey) {
    $public = [Security.Cryptography.CngKey]::Import([Convert]::FromBase64String($PublicKey),
        [Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    $ecdsa = New-Object Security.Cryptography.ECDsaCng($public)
    $ecdsa.HashAlgorithm = [Security.Cryptography.CngAlgorithm]::Sha256
    try { $ecdsa.VerifyData($Data, $Signature) } finally { $ecdsa.Dispose(); $public.Dispose() }
}

# ---- Checks before anything is built ----------------------------------------------------------

$version = [regex]::Match((Get-Content -Raw Cargo.toml), '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
if ($version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') { throw "Cargo.toml's version '$version' isn't MAJOR.MINOR.PATCH." }
$tag = "v$version"
$exeName = "AccountSwitcher-$version.exe"
if (-not (Test-Path -LiteralPath $KeyFile)) { throw "No release key at $KeyFile." }
if (-not $DryRun -and -not $NotesFile) { throw 'Give the release notes with -NotesFile.' }
if ($NotesFile -and -not (Test-Path -LiteralPath $NotesFile)) { throw "Notes file not found: $NotesFile" }
function Get-ReleaseKeys([string]$Source) {
    [regex]::Matches($Source, '"(RUNTMSAA[A-Za-z0-9+/=]{80,})"') | ForEach-Object { $_.Groups[1].Value }
}
$keys = Get-ReleaseKeys (Get-Content -Raw src\update.rs)
if (-not $keys) { throw 'No release key found in src\update.rs.' }

Step "Checking that $tag can be released"
if ((Invoke-Git branch --show-current) -ne 'main') { throw 'Switch to main first.' }
if (Invoke-Git status --porcelain) { throw 'Uncommitted changes: commit them first.' }
$head = Invoke-Git rev-parse HEAD
# A tag already on this commit is an earlier run of this release: keep it and finish the release.
$resumeTag = $false
if (-not $DryRun) {
    Invoke-Git fetch -q origin --tags
    if ($head -ne (Invoke-Git rev-parse origin/main)) { throw 'Local main differs from GitHub main: push or pull first.' }
    $tagged = "$(& git.exe -C $root rev-parse -q --verify "refs/tags/$tag^{commit}")".Trim()
    if ($tagged -and $tagged -ne $head) { throw "Tag $tag is on another commit. Published tags never move: bump the version." }
    $resumeTag = [bool]$tagged
    $existing = Get-GitHubRelease $repo $tag
    if ($existing -and -not $existing.IsDraft) {
        Write-Host "$tag is already published. Nothing to do: https://github.com/$repo/releases/tag/$tag"
        return
    }
    if ($resumeTag) { Write-Host "Tag $tag is already on this commit: finishing that release." }
}
# The keys installed copies trust now: those of the latest release tag before this one (this
# version's if none yet).
$previousTag = $null
try { $previousTag = & git.exe -C $root describe --tags --abbrev=0 --match 'v*' --exclude $tag HEAD 2>$null } catch { }
if ($previousTag) {
    $previousKeys = Get-ReleaseKeys ((Invoke-Git show "$($previousTag):src/update.rs") -join "`n")
    if (-not $previousKeys) { throw "No release key found in $previousTag's src\update.rs." }
} else {
    $previousTag = 'this version'; $previousKeys = $keys
}
# The minimum version installed copies must reach: this one when mandatory, else the previous tag's.
$minimum = $null
if ($resumeTag) {
    # The tag already records this release's minimum, and later releases read it from there.
    $message = (Invoke-Git tag --list $tag --format='%(contents)') -join "`n"
    $found = [regex]::Match($message, '(?m)^minimum-version: ((0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*))$')
    if ($found.Success) { $minimum = $found.Groups[1].Value }
    if ($Mandatory -and $minimum -ne $version) {
        throw "Tag $tag was made without -Mandatory. Run again without it, or release a new version as mandatory."
    }
} elseif ($Mandatory) {
    $minimum = $version
} elseif ($previousTag -ne 'this version') {
    $message = (Invoke-Git tag --list $previousTag --format='%(contents)') -join "`n"
    $found = [regex]::Match($message, '(?m)^minimum-version: ((0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*))$')
    if ($found.Success) { $minimum = $found.Groups[1].Value }
}
$password = Get-KeyPassword
$private = Unprotect-ReleaseKey ([IO.File]::ReadAllBytes($KeyFile)) $password
Write-Host "Version $version, release key unlocked."

# ---- Build, list and sign ---------------------------------------------------------------------

Step 'Running the tests'
. .\scripts\env.ps1
cargo test --quiet
if ($LASTEXITCODE -ne 0) { throw 'The tests failed.' }

Step 'Building the release'
cargo build --release --bin accountswitcher
if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
$dist = Join-Path $root 'dist'
if (Test-Path -LiteralPath $dist) { Remove-Item -LiteralPath $dist -Recurse -Force }
New-Item -ItemType Directory -Path $dist | Out-Null
$exe = Join-Path $dist $exeName
Copy-Item target\release\accountswitcher.exe $exe
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
$built = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart)"
if ($built -ne $version) { throw "The build says version $built, not $version." }

Step 'Writing and signing SHA256SUMS.txt'
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLower()
$sumsPath = Join-Path $dist 'SHA256SUMS.txt'
$list = "$hash *$exeName`n"
if ($minimum) {
    # Must match update::MINIMUM_LINE in src\update.rs.
    $line = [regex]::Match((Get-Content -Raw src\update.rs), 'MINIMUM_LINE: &str = "([0-9]{64} \*minimum-version )"')
    if (-not $line.Success) { throw 'No MINIMUM_LINE found in src\update.rs.' }
    $list += "$($line.Groups[1].Value)$minimum`n"
}
$sums = (New-Object Text.UTF8Encoding($false)).GetBytes($list)
[IO.File]::WriteAllBytes($sumsPath, $sums)
$key = [Security.Cryptography.CngKey]::Import($private, [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
[Array]::Clear($private, 0, $private.Length)
$ecdsa = New-Object Security.Cryptography.ECDsaCng($key)
$ecdsa.HashAlgorithm = [Security.Cryptography.CngAlgorithm]::Sha256
$signature = $ecdsa.SignData($sums)  # IEEE P1363 (r || s), what BCryptVerifySignature takes
$ecdsa.Dispose(); $key.Dispose()
if (-not ($previousKeys | Where-Object { Test-Signature $sums $signature $_ })) {
    throw "Copies of $previousTag would refuse this signature: sign with a key they trust (-KeyFile). Nothing was published."
}
$handover = -not ($keys | Where-Object { Test-Signature $sums $signature $_ })
$sigPath = Join-Path $dist 'SHA256SUMS.txt.sig'
[IO.File]::WriteAllText($sigPath, [Convert]::ToBase64String($signature) + "`n", (New-Object Text.UTF8Encoding($false)))
Write-Host "  $hash  $exeName"
if ($minimum) { Write-Host "  minimum version ${minimum}: older installed copies install this release by themselves" }
else { Write-Host '  no minimum version: installed copies install this release only from Settings' }
Write-Host "  signature accepted by the keys $previousTag trusts"
if ($handover) {
    Write-Host '  this version trusts a different key: sign the next release with that key' -ForegroundColor Yellow
}

if ($DryRun) {
    Write-Host ''
    Write-Host "Dry run: the release is in $dist. Nothing was tagged or published."
    return
}

# ---- Publish ----------------------------------------------------------------------------------

Step "Tagging $tag"
$tagMessage = "AccountSwitcher $version"
if ($minimum) { $tagMessage += "`n`nminimum-version: $minimum" }
$null = Publish-ReleaseTag $root $tag $head $tagMessage

Step 'Uploading a draft, checking it and publishing it'
$files = @($exe, $sumsPath, $sigPath)
Publish-GitHubRelease -Repo $repo -Tag $tag -Title "AccountSwitcher $version" -Files $files -NotesFile $NotesFile -VerifyTag

Step 'Reading the release back as the app does (no sign-in)'
Test-PublicRelease -Repo $repo -Tag $tag -Files $files
Write-Host ''
Write-Host "Released: https://github.com/$repo/releases/tag/$tag"
if ($minimum -eq $version) { Write-Host 'Mandatory: installed copies install it within 10 minutes.' }
elseif ($minimum) { Write-Host "Copies older than $minimum install it within 10 minutes; others only from Settings." }
else { Write-Host 'Installed copies install it only when someone clicks the version in Settings.' }
