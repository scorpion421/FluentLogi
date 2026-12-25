[CmdletBinding()]
param(
    [string]$Version = "0.13.0-beta.1",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [ValidateSet("", "stable", "beta")]
    [string]$Channel = "",
    [string]$MinisignKeyPath = (Join-Path $env:USERPROFILE ".gemini\config\credentials\fluentlogi-minisign.key"),
    [string]$ExpectedPublicKey = "RWST+LFbNn40SUOxBPbpEJjLgSLb6s3CKGf6t2B/noD59YGLISRUNhRl",
    [string]$UpdateFeedDir = ".release\update-feed",
    [string]$GitHubRepo = "scorpion421/FluentLogi",
    [switch]$SkipBuild,
    [switch]$SkipMsi,
    [switch]$SkipSign
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$targetDir = Join-Path $repoRoot "target\release"
$distDir = Join-Path $repoRoot "dist"
$stageDir = Join-Path $distDir "stage-$Version-$Arch"

if (-not $SkipBuild) {
    Write-Host "Building optimized release binaries..."
    Push-Location $repoRoot
    try {
        & cargo build --release -p openlogi -p openlogi-desktop -p openlogi-agent -p openlogi-overlay
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$desktopExe = Join-Path $targetDir "fluentlogi-desktop.exe"
$agentExe = Join-Path $targetDir "fluentlogi-agent.exe"
$overlayExe = Join-Path $targetDir "fluentlogi-overlay.exe"
$cliExe = Join-Path $targetDir "fluentlogi.exe"

foreach ($required in @($desktopExe, $agentExe, $overlayExe, $cliExe)) {
    if (-not (Test-Path -LiteralPath $required)) {
        throw "Expected release binary not found: $required"
    }
}

if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stageDir "bin") | Out-Null
$stageLocalesDir = Join-Path $stageDir "locales"
New-Item -ItemType Directory -Force -Path $stageLocalesDir | Out-Null

Copy-Item -LiteralPath $desktopExe -Destination (Join-Path $stageDir "FluentLogi.exe")
Copy-Item -LiteralPath $agentExe -Destination (Join-Path $stageDir "fluentlogi-agent.exe")
Copy-Item -LiteralPath $overlayExe -Destination (Join-Path $stageDir "fluentlogi-overlay.exe")
Copy-Item -LiteralPath $cliExe -Destination (Join-Path $stageDir "bin\fluentlogi.exe")
Copy-Item -LiteralPath (Join-Path $repoRoot "packaging\windows\fluentlogi-installation.json") -Destination (Join-Path $stageDir "fluentlogi-installation.json")
Copy-Item -Path (Join-Path $repoRoot "crates\openlogi-ui\locales\*.toml") -Destination $stageLocalesDir -Force

foreach ($doc in @("README.md", "CHANGELOG.md", "LICENSE-MIT", "LICENSE-APACHE", "NOTICE")) {
    Copy-Item -LiteralPath (Join-Path $repoRoot $doc) -Destination (Join-Path $stageDir $doc)
}

$zipPath = Join-Path $distDir "FluentLogi-$Version-windows-$Arch-portable.zip"
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}

Write-Host "Creating portable ZIP: $zipPath"
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal

$deliverables = [System.Collections.Generic.List[string]]::new()
$deliverables.Add($zipPath)

if (-not $SkipMsi) {
    $wixCmd = Get-Command wix -ErrorAction SilentlyContinue
    $wixExe = if ($wixCmd) {
        $wixCmd.Source
    } elseif (Test-Path -LiteralPath (Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe")) {
        Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe"
    } else {
        throw "WiX CLI (wix.exe) not found on PATH or in %USERPROFILE%\.dotnet\tools."
    }

    $msiPath = Join-Path $distDir "FluentLogi-$Version-windows-$Arch.msi"
    if (Test-Path -LiteralPath $msiPath) {
        Remove-Item -LiteralPath $msiPath -Force
    }

    $msiVersion = if ($Version -match '^(\d+)\.(\d+)\.(\d+)$') {
        $Version
    } elseif ($Version -match '^(\d+)\.(\d+)\.(\d+)-beta\.(\d+)$') {
        "$($Matches[1]).$($Matches[2]).$($Matches[3]).$($Matches[4])"
    } else {
        throw "Unsupported Windows MSI version format '$Version' (expected X.Y.Z or X.Y.Z-beta.N)."
    }

    $wxsPath = Join-Path $repoRoot "packaging\windows\FluentLogi.wxs"
    Write-Host "Building Windows MSI installer: $msiPath (ProductVersion $msiVersion)"
    & $wixExe build $wxsPath `
        -ext WixToolset.UI.wixext `
        -ext WixToolset.Util.wixext `
        -arch $Arch `
        -d "Version=$msiVersion" `
        -d "ExeFile=$(Join-Path $stageDir 'FluentLogi.exe')" `
        -d "AgentExeFile=$(Join-Path $stageDir 'fluentlogi-agent.exe')" `
        -d "OverlayExeFile=$(Join-Path $stageDir 'fluentlogi-overlay.exe')" `
        -d "CliExeFile=$(Join-Path $stageDir 'bin\fluentlogi.exe')" `
        -d "LocalesDir=$stageLocalesDir" `
        -o $msiPath

    if ($LASTEXITCODE -ne 0) {
        throw "wix build failed with exit code $LASTEXITCODE"
    }
    $deliverables.Add($msiPath)
}

Remove-Item -LiteralPath $stageDir -Recurse -Force

if (-not $SkipSign -and -not [string]::IsNullOrWhiteSpace($MinisignKeyPath) -and (Test-Path -LiteralPath $MinisignKeyPath)) {
    $feedOut = if ([System.IO.Path]::IsPathRooted($UpdateFeedDir)) {
        $UpdateFeedDir
    } else {
        Join-Path $repoRoot $UpdateFeedDir
    }
    Write-Host "Signing Windows deliverables and generating update feed manifests..."
    Push-Location $repoRoot
    try {
        $xtaskArgs = @(
            "run", "--release", "-q", "-p", "xtask", "--",
            "release", "windows-feed",
            "--dist", $distDir,
            "--key-file", $MinisignKeyPath,
            "--tag", "v$Version",
            "--repo", $GitHubRepo,
            "--output-dir", $feedOut
        )
        if (-not [string]::IsNullOrWhiteSpace($Channel)) {
            $xtaskArgs += @("--channel", $Channel)
        }
        if (-not [string]::IsNullOrWhiteSpace($ExpectedPublicKey)) {
            $xtaskArgs += @("--expect-public-key", $ExpectedPublicKey)
        }
        & cargo @xtaskArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo xtask release windows-feed failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }

    foreach ($artifact in @($deliverables)) {
        $sigPath = "$artifact.minisig"
        if (Test-Path -LiteralPath $sigPath) {
            $deliverables.Add($sigPath)
        }
    }
} elseif (-not $SkipSign) {
    Write-Warning "Minisign key not found at '$MinisignKeyPath'; skipping signature and update-feed generation."
}

$checksumPath = Join-Path $distDir "SHA256SUMS.txt"
$lines = foreach ($file in $deliverables) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = Split-Path -Leaf $file
    "$hash  $name"
}
[System.IO.File]::WriteAllLines($checksumPath, $lines, [System.Text.UTF8Encoding]::new($false))

Write-Host "Packaged artifacts in ${distDir}:"
foreach ($item in @($deliverables + $checksumPath)) {
    $info = Get-Item -LiteralPath $item
    Write-Host ("  {0} ({1:N0} bytes)" -f $info.Name, $info.Length)
}
