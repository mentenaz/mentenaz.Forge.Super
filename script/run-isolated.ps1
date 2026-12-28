<#
.SYNOPSIS
    Builds and runs a local Forge build on its own release channel (default:
    dev), isolated from your installed Forge's settings/data and Windows
    single-instance lock.

.DESCRIPTION
    Sets FORGE_DIR_SUFFIX/FORGE_IPC_SUFFIX and ZED_RELEASE_CHANNEL, which
    `crates/app_names/build.rs` bakes into the generated paths, mutex names and
    product identity. The build therefore uses its own data directory (the
    edition `dir` from editions.json plus the channel and "Build"), its own
    taskbar identity, and — because `windows_resources` picks the icon and
    product name from the channel — the channel's own icon and name. The
    binary name and edition directory come from editions.json, so they are not
    repeated here. No source files are modified; the environment variables are
    restored after the build.

.PARAMETER Jobs
    Passed through to `cargo build -j`. Defaults to 8 — see the reasoning
    in CLAUDE.md/session notes: this machine has far more logical cores
    than free RAM can support building in parallel; 8 is a safe default,
    raise it only if you know you have the headroom.

.PARAMETER Release
    Build in release mode instead of debug. This is the cargo profile, not the
    release channel; see -Channel.

.PARAMETER Channel
    Release channel to build: stable, dev, nightly or preview. Defaults to
    "dev", which gives the build the dev channel's product name, icon,
    taskbar identity and data directory, so it is separate from the installed
    stable app.

.PARAMETER Package
    Cargo package to build. Defaults to "zed".

.PARAMETER NoRun
    Build only; don't launch the resulting .exe.

.PARAMETER KeepExisting
    Do not stop a running dev instance before building. By default the script
    stops it, because a running copy holds the exe open, which blocks the
    relink. On channels that use single-instance forwarding it also owns that
    channel's lock, so a new launch would hand its arguments to the old window
    and exit; the dev channel skips forwarding, but still needs the exe closed.

.EXAMPLE
    ./script/run-isolated.ps1

.EXAMPLE
    ./script/run-isolated.ps1 -Jobs 12 -Release
#>
[CmdletBinding()]
Param(
    [int]$Jobs = 8,
    [switch]$Release,
    [string]$Package = "zed",
    [ValidateSet("stable", "dev", "nightly", "preview")]
    [string]$Channel = "dev",
    [switch]$NoRun,
    [switch]$KeepExisting
)

$ErrorActionPreference = "Stop"

$repoRoot = & git rev-parse --show-toplevel
if ($LASTEXITCODE -ne 0) {
    throw "Not inside a git repository."
}
Push-Location $repoRoot

# Read the catalog instead of repeating product names here; build.rs reads the
# same file, so the binary name and data directory cannot drift from it.
$catalog = Get-Content -Raw -LiteralPath (Join-Path $repoRoot "editions.json") | ConvertFrom-Json
$devBin = $catalog.dev_bin
if (-not $devBin) {
    throw "editions.json is missing dev_bin."
}

$requestedEdition = if ($env:FORGE_EDITION) { $env:FORGE_EDITION.Trim().ToLowerInvariant() } else { "forge-super" }
if ($requestedEdition -in @("forge-zed", "zed", "zed-edition")) {
    $editionKey = "forge-zed"
} elseif ($requestedEdition -in @("forge-super", "super")) {
    $editionKey = "forge-super"
} elseif ($requestedEdition -in @("forge-lite", "lite")) {
    $editionKey = "forge-lite"
} else {
    throw "unknown FORGE_EDITION `"$($env:FORGE_EDITION)`"; expected forge-zed, forge-super, or forge-lite"
}

$edition = $catalog.editions.$editionKey
if (-not $edition -or -not $edition.dir) {
    throw "editions.json has no edition `"$editionKey`" with a dir."
}

$channelTitle = switch ($Channel) {
    "stable" { "" }
    "preview" { "Preview" }
    "nightly" { "Nightly" }
    default { "Dev" }
}

# These suffixes are the isolation mechanism itself and deliberately do not
# live in editions.json, which describes the shipped product identities.
$dirSuffix = "Build"
$ipcSuffix = "-CI"
$isolatedDir = "$($edition.dir)$channelTitle$dirSuffix"

$oldDirSuffix = $env:FORGE_DIR_SUFFIX
$oldIpcSuffix = $env:FORGE_IPC_SUFFIX
$oldChannel = $env:ZED_RELEASE_CHANNEL

try {
    $env:FORGE_DIR_SUFFIX = $dirSuffix
    $env:FORGE_IPC_SUFFIX = $ipcSuffix
    $env:ZED_RELEASE_CHANNEL = $Channel

    # The fork's `zed` package builds the `dev_bin` from editions.json, not `zed`.
    $binName = if ($Package -eq "zed") { $devBin } else { $Package }
    $profile = if ($Release) { "release" } else { "debug" }
    $exePath = "target/$profile/$binName.exe"
    $exeFullPath = [System.IO.Path]::GetFullPath((Join-Path $repoRoot $exePath))

    # A running dev instance holds this exe open, which blocks the relink.
    # On channels that use single-instance forwarding it also owns the channel's
    # lock, so a fresh launch would forward its arguments to the old window and
    # exit instead of starting the new build; the dev channel skips forwarding.
    # A `forgedev` from another checkout still shares this exe path and lock.
    $isExistingDevProcess = {
        param($process)
        if (-not $process.ExecutablePath) { return $false }
        if ($process.ExecutablePath -eq $exeFullPath) { return $true }
        $Package -eq "zed" -and [System.IO.Path]::GetFileName($process.ExecutablePath) -eq "$binName.exe"
    }

    if (-not $KeepExisting) {
        $existing = @(Get-CimInstance Win32_Process | Where-Object { & $isExistingDevProcess $_ })
        foreach ($process in $existing) {
            Write-Host "Stopping running dev instance (PID $($process.ProcessId)): $($process.ExecutablePath)" -ForegroundColor Yellow
            Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
        }
        if ($existing.Count -gt 0) {
            # Wait for Windows to release the image and the old instance lock.
            $deadline = (Get-Date).AddSeconds(15)
            do {
                Start-Sleep -Milliseconds 200
                $remaining = @(Get-CimInstance Win32_Process | Where-Object { & $isExistingDevProcess $_ })
            } while ($remaining.Count -gt 0 -and (Get-Date) -lt $deadline)
            if ($remaining.Count -gt 0) {
                throw "A dev instance (PID $($remaining[0].ProcessId)) is still running; close it and retry."
            }
        }
    }

    Write-Host "Building an isolated Forge $Channel build ($isolatedDir)..." -ForegroundColor Cyan

    $cargoArgs = @("build", "-p", $Package, "-j", $Jobs)
    if ($Release) {
        $cargoArgs += "--release"
    }

    Write-Host "Building: cargo $($cargoArgs -join ' ')" -ForegroundColor Cyan
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed (exit code $LASTEXITCODE)."
    }

    if (-not (Test-Path $exePath)) {
        throw "Build succeeded but $exePath was not found."
    }

    if ($NoRun) {
        Write-Host "Built $exePath (isolated as $isolatedDir). Skipping launch (-NoRun)." -ForegroundColor Green
    } else {
        Write-Host "Launching $exeFullPath (isolated as $isolatedDir)..." -ForegroundColor Cyan
        # Use the absolute path: Start-Process resolves relative paths against
        # the host process's current directory, which Set-Location does not
        # necessarily change.
        $process = Start-Process -FilePath $exeFullPath -WorkingDirectory $repoRoot -PassThru

        # Wait for the window. If the process exits here it either crashed or
        # handed off to another instance; staying silent would look like
        # "nothing happened" and leave the installed window in front.
        $deadline = (Get-Date).AddSeconds(15)
        do {
            Start-Sleep -Milliseconds 500
            $process.Refresh()
        } while (-not $process.HasExited -and $process.MainWindowHandle -eq 0 -and (Get-Date) -lt $deadline)

        if ($process.HasExited) {
            $logPath = Join-Path $env:LOCALAPPDATA "$isolatedDir\logs\$isolatedDir.log"
            throw "The dev build exited immediately (code $($process.ExitCode)). Another instance may own the lock, or the app failed to start. See $logPath."
        }

        Write-Host "Started isolated dev instance PID $($process.Id) (data: $isolatedDir). The installed Forge is untouched." -ForegroundColor Green
        try {
            (New-Object -ComObject WScript.Shell).AppActivate($process.Id) | Out-Null
        } catch {
            Write-Host "Could not focus the dev window automatically; it is PID $($process.Id)." -ForegroundColor Yellow
        }

        Wait-Process -Id $process.Id -ErrorAction SilentlyContinue
    }
}
finally {
    if ($null -eq $oldDirSuffix) { Remove-Item Env:FORGE_DIR_SUFFIX -ErrorAction SilentlyContinue } else { $env:FORGE_DIR_SUFFIX = $oldDirSuffix }
    if ($null -eq $oldIpcSuffix) { Remove-Item Env:FORGE_IPC_SUFFIX -ErrorAction SilentlyContinue } else { $env:FORGE_IPC_SUFFIX = $oldIpcSuffix }
    if ($null -eq $oldChannel) { Remove-Item Env:ZED_RELEASE_CHANNEL -ErrorAction SilentlyContinue } else { $env:ZED_RELEASE_CHANNEL = $oldChannel }
    Pop-Location
}
