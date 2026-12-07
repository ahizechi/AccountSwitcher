# The GitHub half of a release, shared by every app that releases from PowerShell.
# The same file lives in each app's scripts folder: change every copy together.
#
# A release is made as a draft, filled, checked against the local files, checked against newer
# releases and only then published. Installed copies never see a draft, so a failure at any step
# leaves nothing public and a re-run picks the draft up again. A published release is never
# edited, replaced or deleted: a broken one is fixed by the next version.
#
# Dot-source it (". .\scripts\release-github.ps1"). It runs gh and git as commands, so tests can
# stand in for them with functions of the same name.

function Invoke-ReleaseGh([string[]]$Arguments) {
  # gh reports "release not found" on stderr; read it rather than let 'Stop' turn it into a throw.
  $errFile = [IO.Path]::GetTempFileName()
  try {
    $ErrorActionPreference = 'Continue'
    $out = & gh @Arguments 2>$errFile
    $code = $LASTEXITCODE
    $err = [IO.File]::ReadAllText($errFile)
  } finally {
    Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
  }
  [pscustomobject]@{ Output = (@($out) -join "`n"); ExitCode = $code; Error = "$err" }
}

function Invoke-ReleaseGhChecked([string[]]$Arguments) {
  $result = Invoke-ReleaseGh $Arguments
  if ($result.ExitCode -ne 0) { throw "gh $($Arguments[0..1] -join ' ') failed: $($result.Error.Trim())" }
  $result.Output
}

function Get-ReleaseFileHash([string]$Path) {
  (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-ReleaseVersionCore([string]$Version) {
  if ($Version -notmatch '^v?(\d+)\.(\d+)\.(\d+)') { return $null }
  [version]("{0}.{1}.{2}" -f $Matches[1], $Matches[2], $Matches[3])
}

# True when tag Mine is a later version than tag Current. 1.2.0 follows 1.2.0-rc.1; build metadata
# and the order between two pre-releases of one version are not compared.
function Test-ReleaseNewer([string]$Mine, [string]$Current) {
  $a = Get-ReleaseVersionCore $Mine
  $b = Get-ReleaseVersionCore $Current
  if (-not $a -or -not $b) { throw "Cannot compare versions $Mine and $Current." }
  if ($a -ne $b) { return ($a -gt $b) }
  ($Current -match '^v?\d+\.\d+\.\d+-') -and ($Mine -notmatch '^v?\d+\.\d+\.\d+-')
}

# The release for a tag, drafts included, or $null when there is none.
function Get-GitHubRelease([string]$Repo, [string]$Tag) {
  $result = Invoke-ReleaseGh @('release', 'view', $Tag, '-R', $Repo, '--json', 'tagName,isDraft,isPrerelease,assets')
  if ($result.ExitCode -ne 0) {
    if ($result.Error -match '(?i)release not found|HTTP 404') { return $null }
    throw "Could not read release $Tag from ${Repo}: $($result.Error.Trim())"
  }
  $release = $result.Output | ConvertFrom-Json
  [pscustomobject]@{
    Tag = $release.tagName
    IsDraft = [bool]$release.isDraft
    IsPrerelease = [bool]$release.isPrerelease
    Assets = @($release.assets | ForEach-Object { [pscustomobject]@{ Name = $_.name; Digest = "$($_.digest)" } })
  }
}

# Tags Commit as Tag and pushes it. A tag already on Commit is kept, so a re-run resumes; a tag on
# any other commit stops the release, because published identity never moves.
function Publish-ReleaseTag([string]$Root, [string]$Tag, [string]$Commit, [string]$Message) {
  $tagged = "$(& git -C $Root rev-parse -q --verify "refs/tags/$Tag^{commit}" 2>$null)".Trim()
  if ($tagged -and $tagged -ne $Commit) {
    throw "Tag $Tag already points at $tagged, not $Commit. Published tags never move: release a new version."
  }
  if (-not $tagged) {
    & git -C $Root tag -a $Tag -m $Message $Commit
    if ($LASTEXITCODE -ne 0) { throw "git tag $Tag failed." }
  }
  $remote = "$(& git -C $Root ls-remote --tags origin "refs/tags/$Tag^{}")".Trim()
  if ($remote -and -not $remote.StartsWith($Commit)) {
    throw "GitHub's tag $Tag points at another commit. Published tags never move: release a new version."
  }
  if (-not $remote) {
    & git -C $Root push -q origin "refs/tags/$Tag"
    if ($LASTEXITCODE -ne 0) { throw "Pushing tag $Tag failed." }
  }
  if ($tagged) { 'existing' } else { 'created' }
}

# Makes or refreshes the draft for Tag, uploads Upload (default: every file in Files), checks that
# the draft holds exactly Files with the same bytes, refuses when a same or newer release is already
# out, then publishes. Files are local paths whose names are the asset names.
function Publish-GitHubRelease {
  param(
    [Parameter(Mandatory = $true)][string]$Repo,
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$Title,
    [Parameter(Mandatory = $true)][string[]]$Files,
    [string[]]$Upload,
    [string]$NotesFile,
    [switch]$Prerelease,
    # The tag already exists in Repo (source and downloads in one repository).
    [switch]$VerifyTag
  )
  if (-not $PSBoundParameters.ContainsKey('Upload')) { $Upload = $Files }
  foreach ($file in $Files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "Release file missing: $file" }
  }
  $names = @($Files | ForEach-Object { [IO.Path]::GetFileName($_) })

  $release = Get-GitHubRelease $Repo $Tag
  if ($release -and -not $release.IsDraft) {
    throw "Release $Tag is already published. Published releases are never changed: release a new version."
  }
  $notesArgs = @()
  if ($NotesFile) { $notesArgs = @('--notes-file', $NotesFile) }
  $channelArgs = @()
  if ($Prerelease) { $channelArgs = @('--prerelease') }
  if (-not $release) {
    if (-not $NotesFile) { throw "Give release notes for $Tag." }
    Write-Host "  creating draft $Tag"
    $createArgs = @('release', 'create', $Tag, '-R', $Repo, '--draft', '--title', $Title) + $channelArgs + $notesArgs
    if ($VerifyTag) { $createArgs += '--verify-tag' }
    $null = Invoke-ReleaseGhChecked $createArgs
  } else {
    Write-Host "  resuming draft $Tag"
    $null = Invoke-ReleaseGhChecked (@('release', 'edit', $Tag, '-R', $Repo, '--title', $Title) + $notesArgs + $channelArgs)
    foreach ($asset in $release.Assets) {
      if ($names -notcontains $asset.Name) {
        $null = Invoke-ReleaseGhChecked @('release', 'delete-asset', $Tag, $asset.Name, '-R', $Repo, '--yes')
      }
    }
  }
  if ($Upload) {
    $null = Invoke-ReleaseGhChecked (@('release', 'upload', $Tag) + $Upload + @('-R', $Repo, '--clobber'))
  }

  $draft = Get-GitHubRelease $Repo $Tag
  if (-not $draft -or -not $draft.IsDraft) { throw "Draft $Tag disappeared during the upload. Nothing was published." }
  $published = @($draft.Assets | ForEach-Object { $_.Name })
  $extra = @($published | Where-Object { $names -notcontains $_ })
  if ($extra) { throw "Draft $Tag holds unexpected files: $($extra -join ', '). Nothing was published." }
  foreach ($file in $Files) {
    $name = [IO.Path]::GetFileName($file)
    $asset = @($draft.Assets | Where-Object { $_.Name -eq $name })
    if ($asset.Count -ne 1) { throw "Draft $Tag is missing $name. Nothing was published." }
    if ($asset[0].Digest -ne "sha256:$(Get-ReleaseFileHash $file)") {
      throw "Draft $Tag's $name differs from the local file. Nothing was published."
    }
    Write-Host "  OK  $name"
  }

  $latest = Invoke-ReleaseGh @('api', "repos/$Repo/releases/latest", '--jq', '.tag_name')
  if ($latest.ExitCode -ne 0 -and $latest.Error -notmatch '(?i)HTTP 404|not found') {
    throw "Could not read $Repo's latest release: $($latest.Error.Trim())"
  }
  if ($latest.ExitCode -eq 0 -and $latest.Output.Trim() -and -not (Test-ReleaseNewer $Tag $latest.Output.Trim())) {
    throw "$($latest.Output.Trim()) is already published, so $Tag would not be an update. It stays a draft."
  }

  $publishArgs = @('release', 'edit', $Tag, '-R', $Repo, '--draft=false')
  if (-not $Prerelease) { $publishArgs += '--latest' }
  $null = Invoke-ReleaseGhChecked $publishArgs
  Write-Host "  published $Tag"
}

# Reads the release the way installed copies do: without signing in. Stable releases must be
# GitHub's latest. FeedUrl, when given, must serve FeedFile's bytes.
function Test-PublicRelease {
  param(
    [Parameter(Mandatory = $true)][string]$Repo,
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string[]]$Files,
    [switch]$Prerelease,
    [string]$FeedUrl,
    [string]$FeedFile,
    [int]$Attempts = 5,
    [int]$DelaySeconds = 3
  )
  $headers = @{ Accept = 'application/vnd.github+json'; 'User-Agent' = 'release-check' }
  $url = if ($Prerelease) { "https://api.github.com/repos/$Repo/releases/tags/$Tag" } else { "https://api.github.com/repos/$Repo/releases/latest" }
  $problem = $null
  for ($attempt = 1; $attempt -le $Attempts; $attempt++) {
    $problem = $null
    try {
      $release = Invoke-RestMethod -UseBasicParsing -Headers $headers -Uri $url
      if ($release.tag_name -ne $Tag -or $release.draft) { $problem = "GitHub's public release is $($release.tag_name), not $Tag." }
      foreach ($file in $Files) {
        if ($problem) { break }
        $name = [IO.Path]::GetFileName($file)
        $asset = @($release.assets | Where-Object { $_.name -eq $name })
        if ($asset.Count -ne 1 -or $asset[0].digest -ne "sha256:$(Get-ReleaseFileHash $file)") {
          $problem = "The public $name doesn't match the local file."
        }
      }
      if (-not $problem -and $FeedUrl) {
        $feed = Invoke-WebRequest -UseBasicParsing -Headers @{ 'User-Agent' = 'release-check' } -Uri $FeedUrl
        # GitHub serves release files as octet-stream, so compare bytes, not text.
        $served = if ($feed.Content -is [byte[]]) { $feed.Content } else { [Text.Encoding]::UTF8.GetBytes("$($feed.Content)") }
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $servedHash = -join ($sha.ComputeHash([byte[]]$served) | ForEach-Object { $_.ToString('x2') }) } finally { $sha.Dispose() }
        if ($servedHash -ne (Get-ReleaseFileHash $FeedFile)) { $problem = "The public update feed at $FeedUrl doesn't match the local one." }
      }
    } catch {
      $problem = "Could not read the public release: $($_.Exception.Message)"
    }
    if (-not $problem) { break }
    if ($attempt -lt $Attempts) { Start-Sleep -Seconds $DelaySeconds }
  }
  if ($problem) { throw "$problem The release is published; check it at https://github.com/$Repo/releases/tag/$Tag" }
  Write-Host "  checked as a stranger: $Tag is public$(if ($FeedUrl) { ' and the update feed matches' })"
}
