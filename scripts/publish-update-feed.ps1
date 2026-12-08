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

$worktreeDir = Join-Path ([System.IO.Path]::GetTempPath()) ("fluentlogi-update-feed-" + [guid]::NewGuid().ToString("N"))

Push-Location $repoRoot
try {
    $branchExists = $false
    & git show-ref --verify --quiet "refs/heads/$Branch"
    if ($LASTEXITCODE -eq 0) {
        $branchExists = $true
    }

    if ($branchExists) {
        & git worktree add $worktreeDir $Branch
    } else {
        & git worktree add --orphan -b $Branch $worktreeDir
    }
    if ($LASTEXITCODE -ne 0) {
        throw "git worktree add failed for branch $Branch"
    }

    try {
        # Clear previous files in worktree (keeping .git metadata file)
        Get-ChildItem -LiteralPath $worktreeDir -Force | Where-Object { $_.Name -ne ".git" } | ForEach-Object {
            Remove-Item -LiteralPath $_.FullName -Recurse -Force
        }

        Copy-Item -Path $channelsSrc -Destination (Join-Path $worktreeDir "channels") -Recurse -Force

        $readme = @"
# FluentLogi update feed

This branch hosts signed static ``latest.json`` manifests consumed by the FluentLogi Windows in-app updater (``gpui-updater``).

- Stable channel: ``channels/stable/latest.json``
- Beta channel: ``channels/beta/latest.json``

Artifacts and detached ``.minisig`` signatures are hosted on [GitHub Releases](https://github.com/scorpion421/FluentLogi/releases).
"@
        [System.IO.File]::WriteAllText((Join-Path $worktreeDir "README.md"), $readme, [System.Text.UTF8Encoding]::new($false))

        Push-Location $worktreeDir
        try {
            & git add -A
            & git diff --cached --quiet
            if ($LASTEXITCODE -ne 0) {
                $msg = if ([string]::IsNullOrWhiteSpace($Version)) {
                    "Update FluentLogi Windows update feed manifests"
                } else {
                    "Update FluentLogi update feed for v$Version"
                }
                & git -c user.name="Antigravity" -c user.email="antigravity@local.dev" commit -m $msg
                if ($LASTEXITCODE -ne 0) {
                    throw "git commit on $Branch failed"
                }
            } else {
                Write-Host "No manifest changes to commit on branch $Branch."
            }
        } finally {
            Pop-Location
        }

        foreach ($remote in $Remotes) {
            & git remote get-url $remote 2>$null | Out-Null
            if ($LASTEXITCODE -ne 0) {
                Write-Host "Skipping unconfigured remote: $remote"
                continue
            }
            Write-Host "Pushing $Branch to $remote..."
            & git push $remote "${Branch}:${Branch}"
            if ($LASTEXITCODE -ne 0) {
                throw "git push $remote $Branch failed"
            }
        }
    } finally {
        & git worktree remove --force $worktreeDir 2>$null | Out-Null
        if (Test-Path -LiteralPath $worktreeDir) {
            Remove-Item -LiteralPath $worktreeDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
} finally {
    Pop-Location
}
