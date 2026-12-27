# A macOS-only stable release must retain all other packages and their original
# signed or version-pinned feeds unchanged. Compare to a separate audited plan.
function Get-RHRemoteRetainedRelease($Plan,[string]$PreviousDirectory) {
    if (!$Plan.retainedVersion) {
        if ($PreviousDirectory) { throw 'Unexpected base for a full release' }
        return [string]$Plan.version
    }
    if (!$PreviousDirectory -or $Plan.preview -or $Plan.macOSVersion -cne $Plan.version) {
        throw 'A macOS-only release needs its audited base and the current macOS feed'
    }
    $base = Get-Content -LiteralPath (Join-Path $PreviousDirectory 'publish-plan.json') -Raw | ConvertFrom-Json
    if ($base.preview -or $base.developmentBuild -or $base.retainedVersion -or
        $base.version -notmatch '^\d+\.\d+\.\d+$' -or $base.tag -cne "v$($base.version)" -or
        $base.version -cne $Plan.retainedVersion -or [version]$base.version -ge [version]$Plan.version -or
        $base.commit -cne $Plan.retainedCommit -or $base.commit -notmatch '^[a-f0-9]{40}$') {
        throw 'Invalid base release identity'
    }
    $isNew = '^(?:releases\.(?:osx-arm64|history)\.json|RHRemote-Moonlight-.*osx-arm64.*|RHRemote-\d+\.\d+\.\d+-source\.zip|build\.json|RELEASE-NOTES\.md|SHA256SUMS\.txt)$'
    $old = @($base.artifacts | Where-Object fileName -cnotmatch $isNew)
    $carried = @($Plan.artifacts | Where-Object fileName -cnotmatch $isNew)
    foreach ($required in 'releases.win.json','releases.android.json','releases.server.win.json','releases.server.win.json.sig','packages.linux.json') {
        if ($old.fileName -cnotcontains $required) { throw "Missing base feed $required" }
    }
    if ($carried.Count -ne $old.Count -or $Plan.artifacts.fileName -cnotcontains 'releases.osx-arm64.json') {
        throw 'Incomplete macOS-only plan'
    }
    foreach ($f in $old) {
        $match = @($carried | Where-Object fileName -ceq $f.fileName)
        if ($match.Count -ne 1 -or $match[0].size -ne $f.size -or $match[0].sha256 -ine $f.sha256) {
            throw "Previous asset changed: $($f.fileName)"
        }
    }
    return [string]$base.version
}
