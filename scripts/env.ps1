# Dot-source before using cargo: . .\scripts\env.ps1
# Loads the MSVC linker and Windows SDK (rc.exe included) into this PowerShell session.
#
# A toolchain folder can be named in ACCOUNTSWITCHER_TOOLS, or sit as `Tools` two levels above
# this project (`<root>\Tools` for `<root>\Projects\AccountSwitcher`). From it, `Rust` is used for
# rustup and cargo, and `VisualStudio\2022\BuildTools` for MSVC. Without one, cargo is taken from
# PATH and Visual Studio's own installer locates the C++ build tools.
$tools = $env:ACCOUNTSWITCHER_TOOLS
if (-not $tools) { $tools = Join-Path $PSScriptRoot '..\..\..\Tools' }
$tools = [IO.Path]::GetFullPath($tools)

$rust = Join-Path $tools 'Rust'
if (Test-Path -LiteralPath (Join-Path $rust 'cargo\bin\cargo.exe')) {
    $env:RUSTUP_HOME = Join-Path $rust 'rustup'
    $env:CARGO_HOME = Join-Path $rust 'cargo'
    $env:Path = "$env:CARGO_HOME\bin;$env:Path"
}

if (-not $env:ACCOUNTSWITCHER_VCVARS_LOADED) {
    $vcvars = Join-Path $tools 'VisualStudio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'
    if (-not (Test-Path -LiteralPath $vcvars)) {
        $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
        $vcvars = $null
        if (Test-Path -LiteralPath $vswhere) {
            $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            if ($vs) { $vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat' }
        }
    }
    if (-not $vcvars -or -not (Test-Path -LiteralPath $vcvars)) {
        throw 'The MSVC build tools were not found. Install Visual Studio Build Tools with "Desktop development with C++".'
    }
    $lines = cmd /c "`"$vcvars`" >nul 2>&1 && set"
    foreach ($line in $lines) {
        if ($line -match '^(LIB|LIBPATH|INCLUDE|PATH|WindowsSdkDir|WindowsSDKVersion|VCToolsInstallDir)=(.*)$') {
            Set-Item -Path "env:$($matches[1])" -Value $matches[2]
        }
    }
    $env:ACCOUNTSWITCHER_VCVARS_LOADED = '1'
}

# Builds the release exe without this PC's folders in it. Rust records source paths for panic
# messages, so without remapping the exe would carry where cargo keeps downloaded crates (and the
# user's profile folder, when cargo lives under it). The flags go in through a --config file, which
# adds them to .cargo/config.toml's rustflags rather than replacing them.
function Invoke-ReleaseBuild {
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
    $project = Split-Path $PSScriptRoot -Parent
    # When several prefixes match, rustc uses the last one: the most specific comes last.
    $maps = [ordered]@{ $env:USERPROFILE = '~'; $project = '.'; $rustupHome = 'rustup'; $cargoHome = 'cargo' }
    $flags = foreach ($from in $maps.Keys) {
        $flag = "--remap-path-prefix=$([IO.Path]::GetFullPath($from).TrimEnd('\'))=$($maps[$from])"
        '"' + $flag.Replace('\', '\\').Replace('"', '\"') + '"'
    }
    $config = Join-Path $project 'target\release-paths.toml'
    New-Item -ItemType Directory -Force (Split-Path $config) | Out-Null
    [IO.File]::WriteAllText($config, "[target.x86_64-pc-windows-msvc]`nrustflags = [$($flags -join ', ')]`n")
    cargo build --release --bin accountswitcher --config $config
}
