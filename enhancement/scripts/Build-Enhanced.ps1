# Windows x64 构建入口。生成的程序独立运行，不依赖构建工具路径。
[CmdletBinding()]
param(
    [string]$Tools,
    [string]$VisualStudioRoot,
    [switch]$BuildOnly,
    [switch]$CheckOnly
)
$ErrorActionPreference = 'Stop'
$project = (Resolve-Path "$PSScriptRoot/../..").Path

# 缓存目录仅在明确传入时使用，正常安装的工具无需配置机器专属路径。
if ($Tools) {
    $Tools = (Resolve-Path -LiteralPath $Tools).Path
    $env:TEMP = $env:TMP = $Tools
    if (Test-Path -LiteralPath "$Tools/cargo/bin/cargo.exe") { $env:CARGO_HOME = "$Tools/cargo" }
    if (Test-Path -LiteralPath "$Tools/rustup/toolchains") { $env:RUSTUP_HOME = "$Tools/rustup" }
}
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:PATH = "$cargoHome/bin;$env:PATH"

# 在本机安装目录中选择实际存在的版本，不固定 VS 和 SDK 的版本号。
function Get-LatestBuildToolDirectory([string]$Root) {
    if (-not $Root -or -not (Test-Path -LiteralPath $Root)) { return $null }
    return Get-ChildItem -LiteralPath $Root -Directory |
        Where-Object { $_.Name -match '^\d+(\.\d+)+$' } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1 -ExpandProperty FullName
}

# 优先沿用开发者终端，也支持定位标准安装或明确指定的 VS 安装目录。
$bin = $env:VCToolsInstallDir
if ($VisualStudioRoot) {
    $installation = (Resolve-Path -LiteralPath $VisualStudioRoot).Path
    $bin = Get-LatestBuildToolDirectory (Join-Path $installation 'VC/Tools/MSVC')
} elseif (-not $bin) {
    $programFilesX86 = ${env:ProgramFiles(x86)}
    if ($programFilesX86) {
        $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio/Installer/vswhere.exe'
        if (Test-Path -LiteralPath $vswhere) {
            $installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            if ($installation) { $bin = Get-LatestBuildToolDirectory (Join-Path $installation 'VC/Tools/MSVC') }
        }
    }
}
if (-not $bin -or -not (Test-Path -LiteralPath "$bin/bin/Hostx64/x64/cl.exe")) {
    throw '未找到 MSVC x64 编译器，请使用 Visual Studio 开发者终端，或通过 VisualStudioRoot 指定安装目录。'
}
$vc = $bin
if ($Tools) {
    $cachedVc = Get-LatestBuildToolDirectory "$Tools/vc/Contents/VC/Tools/MSVC"
    if ($cachedVc) { $vc = $cachedVc }
}
$kit = $env:WindowsSdkDir
if ($Tools -and (Test-Path -LiteralPath "$Tools/microsoft.windows.sdk.cpp/c/Include")) {
    $kit = "$Tools/microsoft.windows.sdk.cpp/c"
} elseif (-not $kit) {
    $installedKits = Get-ItemProperty -Path 'HKLM:/SOFTWARE/Microsoft/Windows Kits/Installed Roots' -ErrorAction SilentlyContinue
    if ($installedKits) { $kit = $installedKits.KitsRoot10 }
}
if (-not $kit) { throw '未找到 Windows SDK，请安装 Windows SDK 或使用已配置的开发者终端。' }
$inc = Get-LatestBuildToolDirectory (Join-Path $kit 'Include')
if (-not $inc) { throw 'Windows SDK 缺少头文件，请检查 SDK 安装。' }
$sdkVersion = Split-Path $inc -Leaf
$sdk = Join-Path $kit "Lib/$sdkVersion"
if ($Tools -and (Test-Path -LiteralPath "$Tools/microsoft.windows.sdk.cpp.x64/c/um/x64")) {
    $sdk = "$Tools/microsoft.windows.sdk.cpp.x64/c"
}
$env:PATH = "$bin/bin/Hostx64/x64;$kit/bin/$sdkVersion/x64;$env:PATH"
$env:LIB = "$vc/lib/x64;$bin/lib/onecore/x64;$sdk/um/x64;$sdk/ucrt/x64;$env:LIB"
$env:INCLUDE = "$vc/include;$inc/um;$inc/ucrt;$inc/shared;$inc/winrt;$env:INCLUDE"
$env:VSCMD_ARG_TGT_ARCH = 'x64'
$env:VCINSTALLDIR = "$bin/"
$env:CARGO_PROFILE_RELEASE_LTO = 'false'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
foreach ($command in @('node', 'cargo')) {
    if (-not (Get-Command $command -ErrorAction SilentlyContinue)) { throw "未找到 $command，请先安装相应构建工具。" }
}
if (-not (Test-Path -LiteralPath "$project/node_modules/.bin/vite.cmd")) { throw '前端依赖未安装，请先在项目目录运行 pnpm install --frozen-lockfile。' }
if ($CheckOnly) { Write-Host '构建环境检查通过，工具路径均按本次环境解析。'; return }
Push-Location $project
try {
    # 将前端资源编译进程序，运行时不需要开发服务器。
    & ./node_modules/.bin/vite.cmd build
    if ($LASTEXITCODE) { throw '前端资源构建失败' }
    Set-Location ./src-tauri
    & cargo build --locked --release --features tauri/custom-protocol --bin cc-switch -j 12
    if ($LASTEXITCODE) { throw '增强版编译失败' }
    if ($BuildOnly) {
        # 验证阶段保留正在运行的程序，由部署步骤备份并替换。
        Write-Host '已生成 src-tauri/target/release/cc-switch.exe'
    } else {
        Copy-Item -LiteralPath ./target/release/cc-switch.exe -Destination "$project/CC-Switch-Enhanced.exe" -Force
        Write-Host '已生成 CC-Switch-Enhanced.exe'
    }
} finally { Pop-Location }