[CmdletBinding()]
Param(
    [Parameter()][Alias('i')][switch]$Install,
    [Parameter()][Alias('h')][switch]$Help,
    [Parameter()][Alias('a')][string]$Architecture,
    [Parameter()][string]$Name
)

. "$PSScriptRoot/lib/workspace.ps1"

# https://stackoverflow.com/questions/57949031/powershell-script-stops-if-program-fails-like-bash-set-o-errexit
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$buildSuccess = $false
$canCodeSign = $false

$OSArchitecture = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    "X64" { "x86_64" }
    "Arm64" { "aarch64" }
    default { throw "Unsupported architecture" }
}

$Architecture = if ($Architecture) {
    $Architecture
} else {
    $OSArchitecture
}

$CargoOutDir = "./target/$Architecture-pc-windows-msvc/release"

function Get-VSArch {
    param(
        [string]$Arch
    )

    switch ($Arch) {
        "x86_64" { "amd64" }
        "aarch64" { "arm64" }
    }
}

function Find-VsDevShell {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) {
        throw "vswhere.exe not found — is Visual Studio installed?"
    }
    $installPath = & $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath
    if (-not $installPath) {
        throw "vswhere found no Visual Studio install with the VC++ x86/x64 tools component."
    }
    $devShell = Join-Path $installPath "Common7\Tools\Launch-VsDevShell.ps1"
    if (-not (Test-Path $devShell)) {
        throw "Launch-VsDevShell.ps1 not found under '$installPath'."
    }
    return $devShell
}

Push-Location
& (Find-VsDevShell) -Arch (Get-VSArch -Arch $Architecture) -HostArch (Get-VSArch -Arch $OSArchitecture)
Pop-Location

$target = "$Architecture-pc-windows-msvc"

if ($Help) {
    Write-Output "Usage: test.ps1 [-Install] [-Help]"
    Write-Output "Build the installer for Windows.\n"
    Write-Output "Options:"
    Write-Output "  -Architecture, -a Which architecture to build (x86_64 or aarch64)"
    Write-Output "  -Install, -i      Run the installer after building."
    Write-Output "  -Help, -h         Show this help message."
    exit 0
}

Push-Location -Path crates/zed
$channel = Get-Content "RELEASE_CHANNEL"
$env:ZED_RELEASE_CHANNEL = $channel
$env:RELEASE_CHANNEL = $channel
Pop-Location

$appExeName = "ForgeSuper"
switch ($channel) {
    "stable" {
        $appId = "{{8A3F0E4C-6B21-4C7D-9E10-2D5A7B9C1F01}"
        $appIconName = "app-icon"
        $appName = "Mentenaz Forge Super"
        $appSetupName = "Mentenaz-Forge-Super-$Architecture"
        # Must match app_names::IPC_STABLE + "-Instance-Mutex".
        $appMutex = "Forge-Super-Editor-Stable-Instance-Mutex"
        # Must match app_names::PRODUCT.dir; the Explorer extension reads
        # Software\Classes\<dir>ContextMenu.
        $regValueName = "ForgeSuper"
        # Must match app_names::APP_ID_STABLE.
        $appUserId = "dev.forge.super"
        # Must match package_identity in editions.json and the names in crates/auto_update_helper/src/appx.rs.
        $appxPackageName = "Mentenaz.Forge.Super"
        $appShellNameShort = "Forge &Super"
        # Must match the CLASS_ID in crates/explorer_command.
        $explorerCommandClsid = "59604d59-ca43-4e15-bc8c-2d80015297bb"
    }
    "preview" {
        $appId = "{{8A3F0E4C-6B21-4C7D-9E10-2D5A7B9C1F02}"
        $appIconName = "app-icon-preview"
        $appName = "Mentenaz Forge Super Preview"
        $appSetupName = "Mentenaz-Forge-Super-Preview-$Architecture"
        # Must match app_names::IPC_PREVIEW + "-Instance-Mutex".
        $appMutex = "Forge-Super-Editor-Preview-Instance-Mutex"
        # Must match app_names::PRODUCT.dir.
        $regValueName = "ForgeSuperPreview"
        $appUserId = "dev.forge.super-Preview"
        $appxPackageName = "Mentenaz.Forge.Super.Preview"
        $appShellNameShort = "Forge &Super Preview"
        $explorerCommandClsid = "70c84040-1e69-458a-bbad-14f15e916d75"
    }
    "nightly" {
        $appId = "{{8A3F0E4C-6B21-4C7D-9E10-2D5A7B9C1F03}"
        $appIconName = "app-icon-nightly"
        $appName = "Mentenaz Forge Super Nightly"
        $appSetupName = "Mentenaz-Forge-Super-Nightly-$Architecture"
        # Must match app_names::IPC_NIGHTLY + "-Instance-Mutex".
        $appMutex = "Forge-Super-Editor-Nightly-Instance-Mutex"
        # Must match app_names::PRODUCT.dir.
        $regValueName = "ForgeSuperNightly"
        $appUserId = "dev.forge.super-Nightly"
        $appxPackageName = "Mentenaz.Forge.Super.Nightly"
        $appShellNameShort = "Forge &Super Nightly"
        $explorerCommandClsid = "177fc2e4-4cf7-4c9e-bdbd-5a40c8059aeb"
    }
    "dev" {
        $appId = "{{8A3F0E4C-6B21-4C7D-9E10-2D5A7B9C1F04}"
        $appIconName = "app-icon-dev"
        $appName = "Mentenaz Forge Super Dev"
        $appSetupName = "Mentenaz-Forge-Super-Dev-$Architecture"
        # Must match app_names::IPC_DEV + "-Instance-Mutex".
        $appMutex = "Forge-Super-Editor-Dev-Instance-Mutex"
        # Must match app_names::PRODUCT.dir.
        $regValueName = "ForgeSuperDev"
        $appUserId = "dev.forge.super-Dev"
        $appShellNameShort = "Forge &Super Dev"
        $explorerCommandClsid = $null
    }
    default { throw "Can't bundle installer for $channel." }
}

# The built-in updater is always off in this fork (see update_explanation in
# crates/auto_update). Set ZED_UPDATE_EXPLANATION before running this script
# only to change the message "Check for Updates" shows.

function CheckEnvironmentVariables {
    if(-not $env:CI) {
        return
    }

    $requiredVars = @('ZED_WORKSPACE', 'RELEASE_VERSION', 'ZED_RELEASE_CHANNEL')

    foreach ($var in $requiredVars) {
        if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($var))) {
            Write-Error "$var is not set"
            exit 1
        }
    }

    # On PRs from forks the signing secrets are not populated,
    # so skip code signing instead of failing, like bundle-mac does.
    $signingVars = @(
        'AZURE_TENANT_ID', 'AZURE_CLIENT_ID', 'AZURE_CLIENT_SECRET',
        'ACCOUNT_NAME', 'CERT_PROFILE_NAME', 'ENDPOINT',
        'FILE_DIGEST', 'TIMESTAMP_DIGEST', 'TIMESTAMP_SERVER'
    )

    $missingVars = @($signingVars | Where-Object { [string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($_)) })
    if ($missingVars.Count -eq 0) {
        $script:canCodeSign = $true
    } else {
        Write-Host "====== WARNING ======"
        Write-Host "One or more of the following variables are missing: $($missingVars -join ', ')"
        Write-Host "This bundle will not be code signed"
        Write-Host "====== WARNING ======"
    }
}

function PrepareForBundle {
    if (Test-Path "$innoDir") {
        Remove-Item -Path "$innoDir" -Recurse -Force
    }
    New-Item -Path "$innoDir" -ItemType Directory -Force
    Copy-Item -Path "$env:ZED_WORKSPACE\crates\zed\resources\windows\*" -Destination "$innoDir" -Recurse -Force
    New-Item -Path "$innoDir\bin" -ItemType Directory -Force
    New-Item -Path "$innoDir\tools" -ItemType Directory -Force

    rustup target add $target
}

function GenerateLicenses {
    . $PSScriptRoot/generate-licenses.ps1
}

function BuildZedAndItsFriends {
    Write-Output "Building Forge and its friends, for channel: $channel"
    # Build forgedev.exe (the shared development binary name; packaging
    # renames it to the edition's install name), cli.exe and
    # auto_update_helper.exe.
    cargo --config .cargo/bundle-config.toml build --release --package zed --package cli --package auto_update_helper --target $target
    Copy-Item -Path ".\$CargoOutDir\forgedev.exe" -Destination "$innoDir\ForgeSuper.exe" -Force
    Copy-Item -Path ".\$CargoOutDir\cli.exe" -Destination "$innoDir\cli.exe" -Force
    Copy-Item -Path ".\$CargoOutDir\auto-update-helper.exe" -Destination "$innoDir\auto_update_helper.exe" -Force
}

function BuildRemoteServer {
    Write-Output "Building remote_server for $target"
    cargo --config .cargo/bundle-config.toml build --release --package remote_server --target $target

    # SSH clients expect remote_server.exe inside the archive.
    Copy-Item -Path ".\$CargoOutDir\remote-server.exe" -Destination "$innoDir\remote_server.exe" -Force
    $remoteServerSrc = (Resolve-Path "$innoDir\remote_server.exe").Path

    if ($canCodeSign) {
        Write-Output "Code signing remote_server.exe"
        & "$innoDir\sign.ps1" $remoteServerSrc
    }

    $remoteServerDst = "$env:ZED_WORKSPACE\target\zed-remote-server-windows-$Architecture.zip"
    Write-Output "Compressing remote_server to $remoteServerDst"
    Compress-Archive -Path $remoteServerSrc -DestinationPath $remoteServerDst -Force
    Remove-Item -Path $remoteServerSrc -Force

    Write-Output "Remote server compressed successfully"
}

function ZipZedAndItsFriendsDebug {
    $items = @(
        ".\$CargoOutDir\forgedev.pdb",
        ".\$CargoOutDir\cli.pdb",
        ".\$CargoOutDir\auto_update_helper.pdb",
        ".\$CargoOutDir\remote_server.pdb"
    )
    if ($explorerCommandClsid) {
        $items += ".\$CargoOutDir\explorer_command.pdb"
    }

    Compress-Archive -Path $items -DestinationPath ".\$CargoOutDir\zed-$env:RELEASE_VERSION-$env:ZED_RELEASE_CHANNEL.dbg.zip" -Force
}


function UploadToSentry {
    if (-not (Get-Command "sentry-cli" -ErrorAction SilentlyContinue)) {
        Write-Output "sentry-cli not found. skipping sentry upload."
        Write-Output "install with: 'winget install -e --id=Sentry.sentry-cli'"
        return
    }
    if ([string]::IsNullOrWhiteSpace($env:SENTRY_AUTH_TOKEN)) {
        Write-Output "missing SENTRY_AUTH_TOKEN. skipping sentry upload."
        return
    }
    Write-Output "Uploading zed debug symbols to sentry..."
    for ($i = 1; $i -le 3; $i++) {
        try {
            sentry-cli debug-files upload --include-sources --wait -p zed -o zed-dev $CargoOutDir
            break
        }
        catch {
            Write-Output "Sentry upload attempt $i failed: $_"
            if ($i -eq 3) {
                Write-Output "All sentry upload attempts failed"
                throw
            }
            Start-Sleep -Seconds 2
        }
    }
}

function MakeAppx {
    New-Item -Path "$innoDir\make_appx" -ItemType Directory -Force
    New-Item -Path "$innoDir\appx" -ItemType Directory -Force
    Copy-Item -Path "$env:ZED_WORKSPACE\crates\zed\resources\$appIconName.png" -Destination "$innoDir\appx\Logo.png"

    $values = @{
        PackageName = $appxPackageName
        ApplicationId = $regValueName
        DisplayName = $appName
        ExplorerCommandClsid = $explorerCommandClsid
    }
    $manifest = Get-Content -Raw -LiteralPath "$innoDir\AppxManifest.xml.in"
    foreach ($key in $values.Keys) {
        $manifest = $manifest.Replace("@$key@", $values[$key])
    }
    Set-Content -LiteralPath "$innoDir\make_appx\AppxManifest.xml" -Value $manifest -Encoding utf8

    # Sparse package files resolve against the external install directory, not the archive.
    $sdk = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64"
    & "$sdk\makeappx.exe" pack /d "$innoDir\make_appx" /p "$innoDir\appx\Zed.appx" /nv
}

function SignZedAndItsFriends {
    if (-not $canCodeSign) {
        return
    }

    $files = "$innoDir\ForgeSuper.exe,$innoDir\cli.exe,$innoDir\auto_update_helper.exe"
    if ($explorerCommandClsid) {
        $files += ",$innoDir\appx\explorer_command.dll,$innoDir\appx\Zed.appx"
    }
    & "$innoDir\sign.ps1" $files
}

function DownloadConpty {
    $url = "https://github.com/microsoft/terminal/releases/download/v1.25.3131.0/Microsoft.Windows.Console.ConPTY.1.25.261109001.nupkg"
    $zipPath = ".\Microsoft.Windows.Console.ConPTY.1.25.261109001.nupkg"
    Invoke-WebRequest -Uri $url -OutFile $zipPath
    Expand-Archive -Path $zipPath -DestinationPath ".\conpty" -Force
}

function CollectFiles {
    Move-Item -Path "$innoDir\cli.exe" -Destination "$innoDir\bin\forge-super.exe" -Force
    Move-Item -Path "$innoDir\zed.sh" -Destination "$innoDir\bin\forge-super" -Force
    Move-Item -Path "$innoDir\auto_update_helper.exe" -Destination "$innoDir\tools\auto_update_helper.exe" -Force
    if($Architecture -eq "aarch64") {
        New-Item -Type Directory -Path "$innoDir\arm64" -Force
        Move-Item -Path ".\conpty\build\native\runtimes\arm64\OpenConsole.exe" -Destination "$innoDir\arm64\OpenConsole.exe" -Force
        Move-Item -Path ".\conpty\runtimes\win-arm64\native\conpty.dll" -Destination "$innoDir\conpty.dll" -Force
    }
    else {
        New-Item -Type Directory -Path "$innoDir\x64" -Force
        New-Item -Type Directory -Path "$innoDir\arm64" -Force
        Move-Item -Path ".\conpty\build\native\runtimes\x64\OpenConsole.exe" -Destination "$innoDir\x64\OpenConsole.exe" -Force
        Move-Item -Path ".\conpty\build\native\runtimes\arm64\OpenConsole.exe" -Destination "$innoDir\arm64\OpenConsole.exe" -Force
        Move-Item -Path ".\conpty\runtimes\win-x64\native\conpty.dll" -Destination "$innoDir\conpty.dll" -Force
    }
}

function BuildInstaller {
    $issFilePath = "$innoDir\zed.iss"

    # Windows runner 2022 default has iscc in PATH, https://github.com/actions/runner-images/blob/main/images/windows/Windows2022-Readme.md
    # Currently, we are using Windows 2022 runner.
    # Windows runner 2025 doesn't have iscc in PATH for now, https://github.com/actions/runner-images/issues/11228
    $innoSetupPath = "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"

    $definitions = @{
        "AppId"          = $appId
        "AppIconName"    = $appIconName
        "OutputDir"      = "$env:ZED_WORKSPACE\target"
        "AppSetupName"   = $appSetupName
        "AppName"        = $appName
        "AppDisplayName" = $appName
        "RegValueName"   = $regValueName
        "AppMutex"       = $appMutex
        "AppExeName"     = $appExeName
        "ResourcesDir"   = "$innoDir"
        "ShellNameShort" = $appShellNameShort
        "AppUserId"      = $appUserId
        "Version"        = "$env:INSTALLER_VERSION"
        # Must match the edition's `scheme` in editions.json.
        "UrlScheme"      = "forgesuper"
        "SourceDir"      = "$env:ZED_WORKSPACE"
    }

    $defs = @()
    if ($explorerCommandClsid) {
        $defs += "/dWithExplorerExtension"
    }
    foreach ($key in $definitions.Keys) {
        $defs += "/d$key=`"$($definitions[$key])`""
    }

    $innoArgs = @($issFilePath) + $defs
    if($canCodeSign) {
        # Checked by zed.iss to decide whether to sign the installer.
        $env:ZED_SIGN_BUNDLE = "1"
        $signTool = "powershell.exe -ExecutionPolicy Bypass -File $innoDir\sign.ps1 `$f"
        $innoArgs += "/sDefaultsign=`"$signTool`""
    }

    # Execute Inno Setup
    Write-Host "🚀 Running Inno Setup: $innoSetupPath $innoArgs"
    $process = Start-Process -FilePath $innoSetupPath -ArgumentList $innoArgs -NoNewWindow -Wait -PassThru

    if ($process.ExitCode -eq 0) {
        Write-Host "✅ Inno Setup successfully compiled the installer"
        $script:setupPath = Join-Path $env:ZED_WORKSPACE "target\$appSetupName.exe"
        if ($env:GITHUB_ENV) {
            Write-Output "SETUP_PATH=target/$appSetupName.exe" >> $env:GITHUB_ENV
        }
        $script:buildSuccess = $true
    }
    else {
        Write-Host "❌ Inno Setup failed: $($process.ExitCode)"
        $script:buildSuccess = $false
    }
}

ParseZedWorkspace
$innoDir = "$env:ZED_WORKSPACE\inno\$Architecture"
# $debugArchive = "$CargoOutDir\zed-$env:RELEASE_VERSION-$env:ZED_RELEASE_CHANNEL.dbg.zip"
# $debugStoreKey = "$env:ZED_RELEASE_CHANNEL/zed-$env:RELEASE_VERSION-$env:ZED_RELEASE_CHANNEL.dbg.zip"

CheckEnvironmentVariables
PrepareForBundle
GenerateLicenses
BuildZedAndItsFriends
BuildRemoteServer
if ($explorerCommandClsid) {
    cargo --config .cargo/bundle-config.toml build --release --features $channel --no-default-features --package explorer_command --target $target
    MakeAppx
    Copy-Item -Path ".\$CargoOutDir\explorer_command.dll" -Destination "$innoDir\appx\explorer_command.dll" -Force
}
SignZedAndItsFriends
ZipZedAndItsFriendsDebug
DownloadConpty
CollectFiles
BuildInstaller

if($env:CI) {
    UploadToSentry
}

if ($buildSuccess) {
    Write-Output "Build successful"
    if ($Install) {
        Write-Output "Installing $setupPath..."
        Start-Process -FilePath $setupPath
    }
    exit 0
}
else {
    Write-Output "Build failed"
    exit 1
}
