<#
.SYNOPSIS
    Times cargo builds of the panel-header variants, so they can be compared.

.DESCRIPTION
    For each variant it makes the code match that variant, then runs two builds
    with `cargo build ... --timings`:

      first-build   the build right after switching to the variant (what the
                    change costs once)
      edit-rebuild  the build after a blank line is added to a gpui_component
                    file (what a later edit to that crate costs)

    It records the seconds, the number of "Compiling" lines (crates built) and
    the exit code, saves each build's log and cargo timing report, and prints a
    table. Results go in target\build-timing\<date-time>\ (target\ is ignored by git).

    Variants:
      shared   gpui_component's own PanelHeader, workspace depends on gpui-component
               (branch panel-header-shared)
      copy     the look-alike header written in dock.rs, no new dependency
               (branch panel-header)

    Each variant is a committed branch. Commit your work first; the script stashes
    tracked changes it finds, but a clean tree is the safe way to start.

    The variant matching the branch you start on is measured first, with your
    uncommitted changes as they are. For any other variant the script stashes
    your tracked changes, switches branch, builds, and puts everything back at
    the end (also if it fails or you press Ctrl+C).

.PARAMETER Variants
    Which variants to measure, in any order. Default: shared, copy.

.PARAMETER CargoArgs
    The cargo command to time (--timings is added). Default: build -j 8.

.PARAMETER TouchFile
    The file edited for the edit-rebuild step.

.PARAMETER SkipEditRebuild
    Only time the first build of each variant.

.EXAMPLE
    script\measure-build-timings.ps1
    script\measure-build-timings.ps1 -Variants shared -SkipEditRebuild
#>
[CmdletBinding()]
param(
    [ValidateSet('shared', 'copy')]
    [string[]]$Variants = @('shared', 'copy'),
    [string[]]$CargoArgs = @('build', '-j', '8'),
    [string]$TouchFile = 'crates/gpui_component/src/panel_header.rs',
    [switch]$SkipEditRebuild
)

$ErrorActionPreference = 'Stop'
$env:CARGO_TERM_COLOR = 'never'

$repoRoot = (git rev-parse --show-toplevel).Trim()
Set-Location $repoRoot

$definitions = @{
    shared = @{ Branch = 'panel-header-shared' }
    copy   = @{ Branch = 'panel-header' }
}

function Get-CurrentBranch { (git branch --show-current).Trim() }
function Test-TrackedChanges { [bool](git status --porcelain --untracked-files=no) }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'cargo was not found on PATH.' }
if (Test-Path (Join-Path (git rev-parse --git-dir) 'MERGE_HEAD')) { throw 'A merge is in progress; finish it first.' }
foreach ($name in $Variants) {
    $branch = $definitions[$name].Branch
    git rev-parse --verify --quiet "refs/heads/$branch" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Branch '$branch' (variant '$name') does not exist." }
}

$startBranch = Get-CurrentBranch
$resultsDir = Join-Path 'target' ('build-timing\' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Force $resultsDir | Out-Null

function Invoke-TimedBuild([string]$Label, [string]$Step) {
    Write-Host ''
    Write-Host ("==> {0} / {1}: cargo {2} --timings" -f $Label, $Step, ($CargoArgs -join ' ')) -ForegroundColor Cyan
    $log = Join-Path $resultsDir "$Label-$Step.log"
    $writer = [System.IO.StreamWriter]::new((Join-Path $repoRoot $log))
    $crates = 0
    $exit = 1
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & cargo @CargoArgs --timings 2>&1 | ForEach-Object {
            $line = "$_"
            $writer.WriteLine($line)
            if ($line -match '^\s*Compiling ') {
                $crates++
                if ($crates % 25 -eq 0) { Write-Host -NoNewline '.' }
            }
        }
        $exit = $LASTEXITCODE
    }
    finally {
        $sw.Stop()
        $ErrorActionPreference = $previous
        $writer.Dispose()
    }
    Write-Host ''
    $report = 'target\cargo-timings\cargo-timing.html'
    if (Test-Path $report) { Copy-Item $report (Join-Path $resultsDir "$Label-$Step.html") -Force }
    $seconds = [math]::Round($sw.Elapsed.TotalSeconds, 0)
    Write-Host ("    {0}s ({1:N1} min), {2} crates compiled, exit code {3}" -f $seconds, ($seconds / 60), $crates, $exit)
    if ($exit -ne 0) { Write-Host "    The build failed; see $log" -ForegroundColor Red }
    [pscustomobject]@{
        Variant      = $Label
        Step         = $Step
        Seconds      = $seconds
        Minutes      = [math]::Round($seconds / 60, 1)
        CratesBuilt  = $crates
        ExitCode     = $exit
    }
}

# The variant on the branch we start from goes first, so its uncommitted
# changes are still in place; everything else needs a switch.
$order = $Variants | Sort-Object { if ($definitions[$_].Branch -eq $startBranch) { 0 } else { 1 } }

$results = @()
$stashed = $false
$onOtherBranch = $false

try {
    foreach ($name in $order) {
        $def = $definitions[$name]

        if ($def.Branch -ne (Get-CurrentBranch)) {
            if ($onOtherBranch) {
                git checkout -- . | Out-Null
            }
            elseif (Test-TrackedChanges) {
                Write-Host 'Stashing your tracked changes (they come back at the end).' -ForegroundColor Yellow
                git stash push -m 'measure-build-timings' | Out-Null
                $stashed = $true
            }
            git switch $def.Branch | Out-Null
            $onOtherBranch = ($def.Branch -ne $startBranch)
        }

        Write-Host ("`n##### Variant '{0}' on branch {1}" -f $name, (Get-CurrentBranch)) -ForegroundColor Green
        $results += Invoke-TimedBuild $name 'first-build'

        if (-not $SkipEditRebuild) {
            Add-Content -Path $TouchFile -Value ''
            try {
                $results += Invoke-TimedBuild $name 'edit-rebuild'
            }
            finally {
                git checkout -- $TouchFile | Out-Null
            }
        }

        # cargo may have rewritten Cargo.lock for this variant; leave the branch as it was.
        if ($onOtherBranch) { git checkout -- . | Out-Null }
    }
}
finally {
    if ($onOtherBranch) { git checkout -- . | Out-Null }
    if ((Get-CurrentBranch) -ne $startBranch) { git switch $startBranch | Out-Null }
    if ($stashed) {
        Write-Host 'Restoring your stashed changes.' -ForegroundColor Yellow
        git stash pop | Out-Null
    }
}

Write-Host ''
Write-Host 'Results' -ForegroundColor Green
$results | Format-Table -AutoSize
$csv = Join-Path $resultsDir 'results.csv'
$results | Export-Csv -Path $csv -NoTypeInformation
Write-Host "Saved: $csv"
Write-Host "Logs and cargo timing reports are in $resultsDir"
