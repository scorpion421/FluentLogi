[CmdletBinding()]
param(
    [string]$FeedDir = ".release\update-feed",
    [string]$Branch = "update-feed",
    [string[]]$Remotes = @("github", "origin"),
    [string]$Version = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$sourceFeed = if ([System.IO.Path]::IsPathRooted($FeedDir)) {
    $FeedDir
} else {
    Join-Path $repoRoot $FeedDir
}
$channelsSrc = Join-Path $sourceFeed "channels"

if (-not (Test-Path -LiteralPath $channelsSrc)) {
    throw "Update feed channels directory not found: $channelsSrc"
}

$readmeContent = @"
# FluentLogi update feed

This branch hosts signed static ``latest.json`` manifests consumed by the FluentLogi Windows in-app updater (``gpui-updater``).

- Stable channel: ``channels/stable/latest.json``
- Beta channel: ``channels/beta/latest.json``

Artifacts and detached ``.minisig`` signatures are hosted on [GitHub Releases](https://github.com/scorpion421/FluentLogi/releases).
"@
$readmeTemp = Join-Path $sourceFeed "README.md"
[System.IO.File]::WriteAllText($readmeTemp, $readmeContent, [System.Text.UTF8Encoding]::new($false))

$gitDir = Join-Path $repoRoot ".git"
$tempIndex = Join-Path $gitDir ("update-feed-" + [guid]::NewGuid().ToString("N") + ".index")
$prevGitIndex = $env:GIT_INDEX_FILE

Push-Location $repoRoot
try {
    $env:GIT_INDEX_FILE = $tempIndex

    $parentRef = "refs/heads/$Branch"
    $parentCommit = (& git rev-parse --verify --quiet $parentRef 2>$null)
    $hasParent = ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($parentCommit))
    if ($hasParent) {
        $parentCommit = $parentCommit.Trim()
        # Pre-seed the temporary index from the existing update-feed tree so
        # publishing a beta-only feed always preserves channels/stable/latest.json.
        & git read-tree $parentRef
        if ($LASTEXITCODE -ne 0) {
            throw "git read-tree $parentRef failed"
        }
    }

    $entries = [System.Collections.Generic.List[pscustomobject]]::new()
    $entries.Add([pscustomobject]@{
        RepoPath = "README.md"
        DiskPath = $readmeTemp
    })

    $sourceRootFull = [System.IO.Path]::GetFullPath($sourceFeed).TrimEnd('\', '/')
    Get-ChildItem -LiteralPath $channelsSrc -Recurse -File | Sort-Object FullName | ForEach-Object {
        $full = [System.IO.Path]::GetFullPath($_.FullName)
        $rel = $full.Substring($sourceRootFull.Length).TrimStart('\', '/').Replace('\', '/')
        $entries.Add([pscustomobject]@{
            RepoPath = $rel
            DiskPath = $full
        })
    }

    foreach ($entry in $entries) {
        $blob = (& git hash-object -w -- $entry.DiskPath)
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($blob)) {
            throw "git hash-object failed for $($entry.DiskPath)"
        }
        $blob = $blob.Trim()
        & git update-index --add --cacheinfo "100644,$blob,$($entry.RepoPath)"
        if ($LASTEXITCODE -ne 0) {
            throw "git update-index failed for $($entry.RepoPath)"
        }
    }

    $tree = (& git write-tree)
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($tree)) {
        throw "git write-tree failed for branch $Branch"
    }
    $tree = $tree.Trim()

    $needsCommit = $true
    if ($hasParent) {
        $existingTree = (& git rev-parse --verify --quiet "${parentRef}^{tree}" 2>$null)
        if ($LASTEXITCODE -eq 0 -and $existingTree -and $existingTree.Trim() -eq $tree) {
            $needsCommit = $false
        }
    }

    if ($needsCommit) {
        $msg = if ([string]::IsNullOrWhiteSpace($Version)) {
            "Update FluentLogi Windows update feed manifests"
        } else {
            "Update FluentLogi update feed for v$Version"
        }
        $env:GIT_AUTHOR_NAME = "Antigravity"
        $env:GIT_AUTHOR_EMAIL = "antigravity@local.dev"
        $env:GIT_COMMITTER_NAME = "Antigravity"
        $env:GIT_COMMITTER_EMAIL = "antigravity@local.dev"
        try {
            if ($hasParent) {
                $commit = (& git commit-tree $tree -p $parentCommit -m $msg)
            } else {
                $commit = (& git commit-tree $tree -m $msg)
            }
            if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commit)) {
                throw "git commit-tree on $Branch failed"
            }
            $commit = $commit.Trim()
            & git update-ref $parentRef $commit
            if ($LASTEXITCODE -ne 0) {
                throw "git update-ref $parentRef failed"
            }
            Write-Host "Updated $parentRef -> $commit"
        } finally {
            Remove-Item Env:GIT_AUTHOR_NAME -ErrorAction SilentlyContinue
            Remove-Item Env:GIT_AUTHOR_EMAIL -ErrorAction SilentlyContinue
            Remove-Item Env:GIT_COMMITTER_NAME -ErrorAction SilentlyContinue
            Remove-Item Env:GIT_COMMITTER_EMAIL -ErrorAction SilentlyContinue
        }
    } else {
        Write-Host "No manifest changes to commit on branch $Branch."
    }

    if ($null -eq $prevGitIndex) {
        Remove-Item Env:GIT_INDEX_FILE -ErrorAction SilentlyContinue
    } else {
        $env:GIT_INDEX_FILE = $prevGitIndex
    }

    foreach ($remote in $Remotes) {
        & git remote get-url $remote 2>$null | Out-Null
        if ($LASTEXITCODE -ne 0) {
            Write-Host "Skipping unconfigured remote: $remote"
            continue
        }
        Write-Host "Pushing $Branch to $remote..."
        & git push $remote "refs/heads/${Branch}:refs/heads/${Branch}"
        if ($LASTEXITCODE -ne 0) {
            throw "git push $remote $Branch failed"
        }
    }
} finally {
    if ($null -eq $prevGitIndex) {
        Remove-Item Env:GIT_INDEX_FILE -ErrorAction SilentlyContinue
    } else {
        $env:GIT_INDEX_FILE = $prevGitIndex
    }
    if (Test-Path -LiteralPath $tempIndex) {
        Remove-Item -LiteralPath $tempIndex -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
