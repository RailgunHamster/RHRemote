# Publish a new Mac client without triggering unrelated updates on other platforms.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PreviousDirectory,
    [Parameter(Mandatory)][string]$MacOSDirectory,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'macos-release.ps1')
. (Join-Path $PSScriptRoot 'retained-release.ps1')
. (Join-Path $PSScriptRoot 'release-notes.ps1')
. (Join-Path $PSScriptRoot 'server-update-signing.ps1')
$repo = Split-Path $PSScriptRoot -Parent
$commit = git -C $repo rev-parse HEAD
if ($LASTEXITCODE -or $commit -notmatch '^[a-f0-9]{40}$') { throw 'Missing release commit' }
$dirty = git -C $repo status --porcelain --untracked-files=no --ignore-submodules=all
if ($LASTEXITCODE -or $dirty) { throw 'Dirty release sources' }
$base = Get-Content -LiteralPath (Join-Path $PreviousDirectory 'publish-plan.json') -Raw | ConvertFrom-Json
if ($base.commit -cne (git -C $repo rev-parse 'HEAD^')) { throw 'Expected the immediately preceding release' }
$historyPath = Join-Path $repo 'client/shared/release-history.json'
$history = Get-Content -LiteralPath $historyPath -Raw | ConvertFrom-Json -DateKind String
$release = $history.releases[0]
$version = $release.version
if ($version -notmatch '^\d+\.\d+\.\d+$' -or $history.releases[1].version -cne $base.version) { throw 'Unexpected release order' }
if ((Get-Content (Join-Path $repo 'client/crates/rhremote-ui/Cargo.toml')) -cnotcontains ('version = "'+$version+'"')) { throw 'Unexpected UI version' }
$mac = Get-RHRemoteMacRelease $MacOSDirectory $version
$notes = New-RHRemoteReleaseNotes -PublishedAt $release.publishedAt -Notes ([IO.File]::ReadAllText((Join-Path $repo "design/RELEASE-NOTES-v$version.md")))
if ($notes.notes -cne $release.notes) { throw 'History does not match release notes' }
$out = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path -LiteralPath $out) { throw 'Use a new output directory' }
$null = New-Item -ItemType Directory -Path $out
foreach ($file in $base.artifacts) {
    $name = $file.fileName
    if ($name -notmatch '^[A-Za-z0-9_.-]+$' -or $name -in @('.', '..')) { throw 'Unsafe file name' }
    if ($name -in 'build.json','RELEASE-NOTES.md','releases.history.json','SHA256SUMS.txt',"RHRemote-$($base.version)-source.zip" -or $name -match 'osx-arm64') { continue }
    Copy-Item -LiteralPath (Join-Path $PreviousDirectory $name) -Destination $out
}
$server = Test-RHRServerUpdateManifest -Manifest "$out/releases.server.win.json" -Signature "$out/releases.server.win.json.sig"
if ($server.releaseTag -cne $base.tag) { throw 'Unexpected signed server feed' }
foreach ($name in $mac.fileNames) {
    if ($name -cne $mac.feedName) { Copy-Item -LiteralPath (Join-Path $MacOSDirectory $name) -Destination $out }
}
$mac.feed.Assets[0] | Add-Member -NotePropertyName NotesMarkdown -NotePropertyValue $notes.notes -Force
$mac.feed | Add-Member -NotePropertyName PublishedAt -NotePropertyValue $notes.publishedAt -Force
function Write-ReleaseJson([string]$Name, $Value) {
    [IO.File]::WriteAllText((Join-Path $out $Name), ($Value | ConvertTo-Json -Depth 12), [Text.UTF8Encoding]::new($false))
}
Write-ReleaseJson $mac.feedName $mac.feed
Copy-Item -LiteralPath $historyPath -Destination "$out/releases.history.json"
[IO.File]::WriteAllText("$out/RELEASE-NOTES.md", $notes.notes, [Text.UTF8Encoding]::new($false))
$meta = Get-Content (Join-Path $PreviousDirectory 'build.json') -Raw | ConvertFrom-Json -AsHashtable -DateKind String
$meta.retainedCommit = $base.commit
$meta.sourceCommit = $commit
$meta.macOSVersion = $version
$meta.publishedAt = $notes.publishedAt
Write-ReleaseJson 'build.json' $meta
& git -C $repo archive --format=zip --output="$out/RHRemote-$version-source.zip" $commit
if ($LASTEXITCODE) { throw 'Cannot build public source archive' }
$files = @(Get-ChildItem -LiteralPath $out -File | Sort-Object Name)
$sums = @($files | ForEach-Object { (Get-FileHash $_.FullName).Hash.ToLowerInvariant()+'  '+$_.Name })
[IO.File]::WriteAllLines("$out/SHA256SUMS.txt",$sums,[Text.UTF8Encoding]::new($false))
$items = @(Get-ChildItem -LiteralPath $out -File | Sort-Object Name | ForEach-Object {
    [ordered]@{fileName=$_.Name;size=$_.Length;sha256=(Get-FileHash $_.FullName).Hash.ToLowerInvariant()}
})
$plan = [ordered]@{version=$version;tag="v$version";preview=$false;commit=$commit;developmentBuild=$false;macOSVersion=$version;retainedVersion=$base.version;retainedCommit=$base.commit;artifacts=$items}
Assert-RHRemoteMacPublishPlan $out $plan
$null = Get-RHRemoteRetainedRelease $plan $PreviousDirectory
Write-ReleaseJson 'publish-plan.json' $plan
[pscustomobject]@{directory=$out;commit=$commit;tag=$plan.tag;artifacts=$items.Count;retained=$base.version}
