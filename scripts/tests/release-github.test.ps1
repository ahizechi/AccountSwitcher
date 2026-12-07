# unit: release-github.ps1 against a fake GitHub (gh and the public API) and a disposable Git
# origin. Shared with every app that releases from PowerShell; change every copy together.
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\tests\release-github.test.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path (Split-Path -Parent $PSScriptRoot) 'release-github.ps1')

$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$root = Join-Path $tempRoot ('release-github-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object Text.UTF8Encoding($false)
function Require($Condition, [string]$Message) { if (-not $Condition) { throw "FAIL: $Message" } }
function Write-Fixture([string]$Path, [string]$Text) {
  [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Path)) | Out-Null
  [IO.File]::WriteAllText($Path, $Text, $utf8)
}
function Get-Sha([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }

# ---- Fake GitHub: one repository's releases, keyed by tag --------------------------------------
$script:hub = $null
function New-Hub { $script:hub = @{ Releases = @{}; Calls = New-Object 'Collections.Generic.List[string]'; Corrupt = ''; Latest = $null; Feed = $null } }
function gh {
  $call = $args -join ' '
  $script:hub.Calls.Add($call)
  $global:LASTEXITCODE = 0
  $tag = $args[2]
  $release = $script:hub.Releases[$tag]
  switch ("$($args[0]) $($args[1])") {
    'release view' {
      if (-not $release) { $global:LASTEXITCODE = 1; Write-Error 'release not found'; return }
      $assets = @($release.Assets.Keys | ForEach-Object { @{ name = $_; digest = 'sha256:' + $release.Assets[$_] } })
      return (@{ tagName = $tag; isDraft = $release.Draft; isPrerelease = $false; assets = $assets } | ConvertTo-Json -Depth 4 -Compress)
    }
    'release create' {
      Require ($args -contains '--draft') 'releases must be created as drafts'
      $script:hub.Releases[$tag] = @{ Draft = $true; Assets = @{} }
      return
    }
    'release edit' {
      if ($args -contains '--draft=false') {
        $release.Draft = $false
        $script:hub.Latest = $tag
      }
      return
    }
    'release upload' {
      Require $release.Draft 'uploads must go to a draft'
      foreach ($file in $args[3..($args.Count - 1)] | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }) {
        $name = [IO.Path]::GetFileName($file)
        $release.Assets[$name] = if ($name -eq $script:hub.Corrupt) { '0' * 64 } else { Get-Sha $file }
      }
      return
    }
    'release delete-asset' { Require $release.Draft 'assets are removed only from drafts'; $release.Assets.Remove($args[3]); return }
    'api repos/acme/app/releases/latest' {
      if (-not $script:hub.Latest) { $global:LASTEXITCODE = 1; Write-Error 'HTTP 404: Not Found'; return }
      return $script:hub.Latest
    }
    default { throw "Unexpected gh call: $call" }
  }
}
function Invoke-RestMethod {
  param($Uri, $Headers, [switch]$UseBasicParsing)
  Require (-not $Headers.ContainsKey('Authorization')) 'the public check must not sign in'
  $tag = $script:hub.Latest
  $release = $script:hub.Releases[$tag]
  [pscustomobject]@{ tag_name = $tag; draft = $release.Draft
    assets = @($release.Assets.Keys | ForEach-Object { [pscustomobject]@{ name = $_; digest = 'sha256:' + $release.Assets[$_] } }) }
}
function Invoke-WebRequest {
  param($Uri, $Headers, [switch]$UseBasicParsing)
  [pscustomobject]@{ Content = [Text.Encoding]::UTF8.GetBytes($script:hub.Feed) }
}
function Start-Sleep { }

function Test-Case([string]$Name, [scriptblock]$Body) {
  New-Hub
  & $Body
  Write-Host "PASS $Name"
}
function Get-Error([scriptblock]$Body) { try { & $Body *> $null; '' } catch { $_.Exception.Message } }

try {
  $app = Join-Path $root 'files'
  Write-Fixture "$app\App-1.2.0.exe" 'installer bytes'
  Write-Fixture "$app\SHA256SUMS.txt" 'sums'
  Write-Fixture "$app\SHA256SUMS.txt.sig" 'signature'
  Write-Fixture "$app\notes.md" '- Fixed a thing.'
  Write-Fixture "$app\latest.json" '{"version":"1.2.0"}'
  $files = @("$app\App-1.2.0.exe", "$app\SHA256SUMS.txt", "$app\SHA256SUMS.txt.sig")
  $publish = @{ Repo = 'acme/app'; Tag = 'v1.2.0'; Title = 'App 1.2.0'; Files = $files; NotesFile = "$app\notes.md" }

  Test-Case 'a fresh release is drafted, checked, then published' {
    Publish-GitHubRelease @publish *> $null
    $calls = @($script:hub.Calls)
    $create = [Array]::FindIndex($calls, [Predicate[string]]{ param($c) $c -like 'release create*' })
    $upload = [Array]::FindIndex($calls, [Predicate[string]]{ param($c) $c -like 'release upload*' })
    $publishAt = [Array]::FindIndex($calls, [Predicate[string]]{ param($c) $c -like '*--draft=false*' })
    Require ($create -ge 0 -and $create -lt $upload -and $upload -lt $publishAt) "order was: $($calls -join ' | ')"
    Require (-not $script:hub.Releases['v1.2.0'].Draft) 'the release must end published'
    Test-PublicRelease -Repo acme/app -Tag v1.2.0 -Files $files -Attempts 1 *> $null
  }

  Test-Case 'a damaged upload stays a draft' {
    $script:hub.Corrupt = 'App-1.2.0.exe'
    $err = Get-Error { Publish-GitHubRelease @publish }
    Require ($err -like '*differs from the local file*') "got: $err"
    Require $script:hub.Releases['v1.2.0'].Draft 'a damaged release must not be published'
  }

  Test-Case 'an unfinished draft is resumed and stray files removed' {
    $script:hub.Releases['v1.2.0'] = @{ Draft = $true; Assets = @{ 'old.zip' = '1' * 64; 'App-1.2.0.exe' = '2' * 64 } }
    Publish-GitHubRelease @publish *> $null
    $release = $script:hub.Releases['v1.2.0']
    Require (-not $release.Draft -and -not $release.Assets.ContainsKey('old.zip')) 'the draft must be cleaned and published'
    Require (-not ($script:hub.Calls | Where-Object { $_ -like 'release create*' })) 'a draft must not be created twice'
  }

  Test-Case 'a published release is never changed' {
    $script:hub.Releases['v1.2.0'] = @{ Draft = $false; Assets = @{} }
    $err = Get-Error { Publish-GitHubRelease @publish }
    Require ($err -like '*already published*') "got: $err"
    Require (@($script:hub.Calls).Count -eq 1) 'only the read may run'
  }

  Test-Case 'a newer published release keeps this one a draft' {
    $script:hub.Releases['v1.3.0'] = @{ Draft = $false; Assets = @{} }
    $script:hub.Latest = 'v1.3.0'
    $err = Get-Error { Publish-GitHubRelease @publish }
    Require ($err -like '*v1.3.0 is already published*') "got: $err"
    Require $script:hub.Releases['v1.2.0'].Draft 'the older release must stay a draft'
  }

  Test-Case 'a final version follows its own pre-release' {
    $script:hub.Releases['v1.2.0-rc.1'] = @{ Draft = $false; Assets = @{} }
    $script:hub.Latest = 'v1.2.0-rc.1'
    Publish-GitHubRelease @publish *> $null
    Require (-not $script:hub.Releases['v1.2.0'].Draft) '1.2.0 must publish over 1.2.0-rc.1'
    Require (-not (Test-ReleaseNewer 'v1.2.0-rc.2' 'v1.2.0')) 'a pre-release must not follow its final version'
  }

  Test-Case 'the public check catches a stale feed and a wrong file' {
    $script:hub.Releases['v1.2.0'] = @{ Draft = $true; Assets = @{} }
    Publish-GitHubRelease @publish *> $null
    $script:hub.Feed = '{"version":"1.1.0"}'
    $err = Get-Error { Test-PublicRelease -Repo acme/app -Tag v1.2.0 -Files $files -FeedUrl 'https://example.invalid/latest.json' -FeedFile "$app\latest.json" -Attempts 2 }
    Require ($err -like '*update feed*') "got: $err"
    $script:hub.Feed = '{"version":"1.2.0"}'
    Test-PublicRelease -Repo acme/app -Tag v1.2.0 -Files $files -FeedUrl 'https://example.invalid/latest.json' -FeedFile "$app\latest.json" -Attempts 1 *> $null
    $script:hub.Releases['v1.2.0'].Assets['SHA256SUMS.txt'] = '0' * 64
    $err = Get-Error { Test-PublicRelease -Repo acme/app -Tag v1.2.0 -Files $files -Attempts 1 }
    Require ($err -like "*SHA256SUMS.txt doesn't match*") "got: $err"
  }

  # ---- Tags, against a real disposable origin ---------------------------------------------------
  Test-Case 'tags are created once, resumed on the same commit and never moved' {
    $origin = Join-Path $root 'origin.git'
    $work = Join-Path $root 'work'
    & git.exe init -q --bare $origin
    & git.exe init -q -b main $work
    $id = @('-c', 'user.name=Fixture', '-c', 'user.email=0+fixture@users.noreply.github.com', '-c', 'commit.gpgsign=false', '-c', 'tag.gpgsign=false')
    & git.exe -C $work @id commit -q --allow-empty -m 'chore: fixture one'
    & git.exe -C $work remote add origin $origin
    & git.exe -C $work push -q origin main
    $first = "$(& git.exe -C $work rev-parse HEAD)".Trim()
    & git.exe -C $work @id commit -q --allow-empty -m 'chore: fixture later'
    $env:GIT_COMMITTER_NAME = 'Fixture'; $env:GIT_COMMITTER_EMAIL = '0+fixture@users.noreply.github.com'
    $env:GIT_CONFIG_COUNT = '1'; $env:GIT_CONFIG_KEY_0 = 'tag.gpgsign'; $env:GIT_CONFIG_VALUE_0 = 'false'
    Require ((Publish-ReleaseTag $work v1.2.0 $first 'App 1.2.0') -eq 'created') 'the first run creates the tag'
    Require ("$(& git.exe -C $origin rev-parse 'v1.2.0^{commit}')".Trim() -eq $first) 'the tag reaches the origin, on the recorded commit'
    Require ((Publish-ReleaseTag $work v1.2.0 $first 'App 1.2.0') -eq 'existing') 'a re-run keeps the tag'
    & git.exe -C $work tag -d v1.2.0 *> $null
    Require ((Publish-ReleaseTag $work v1.2.0 $first 'App 1.2.0') -eq 'created') 'a local tag is restored from the same commit'
    & git.exe -C $work @id commit -q --allow-empty -m 'chore: fixture two'
    $second = "$(& git.exe -C $work rev-parse HEAD)".Trim()
    $err = Get-Error { Publish-ReleaseTag $work v1.2.0 $second 'App 1.2.0' }
    Require ($err -like '*never move*') "got: $err"
  }
  Write-Host 'All release-github checks passed.'
} finally {
  Remove-Item Env:GIT_COMMITTER_NAME, Env:GIT_COMMITTER_EMAIL, Env:GIT_CONFIG_COUNT, Env:GIT_CONFIG_KEY_0, Env:GIT_CONFIG_VALUE_0 -ErrorAction SilentlyContinue
  $owned = [IO.Path]::GetFullPath($root)
  if ($owned.StartsWith($tempRoot.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase) -and (Split-Path $owned -Leaf) -match '^release-github-test-[a-f0-9]{32}$') {
    if (Test-Path -LiteralPath $owned) { Remove-Item -LiteralPath $owned -Recurse -Force }
  }
}
