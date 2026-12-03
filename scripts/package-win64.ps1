# ATLAS Windows 11 x64 Release Packager
#
# Builds the four release Rust binaries and portable llama-server.exe (if not already built),
# stages a clean self-contained release folder, and produces:
#   dist\ATLAS-<Version>-windows-x64.zip
#   dist\ATLAS-<Version>-windows-x64.zip.sha256
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-win64.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-win64.ps1 -Version v1.0.0 -SkipBuild
param(
    [string]$Version = "v1.0.0",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$ROOT = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $ROOT

$MANIFEST    = Join-Path $ROOT "rust\Cargo.toml"
$RELEASE_DIR = Join-Path $ROOT "rust\target\release"
$LLAMA_SRC   = Join-Path $ROOT "tools\llama.cpp"
$LLAMA_BUILD = Join-Path $LLAMA_SRC "build-win64"
# MinGW's ld cannot handle spaces in paths, and the Vulkan shader generator nests its
# objects deep enough to pass CMake's 250-character object path limit. Build elsewhere
# when the checkout path is long or has a space.
if ($LLAMA_BUILD.Contains(" ") -or $LLAMA_BUILD.Length -gt 60) {
    $LLAMA_BUILD = Join-Path $env:SystemDrive "atlas-llama-build"
}
$LLAMA_EXE   = Join-Path $LLAMA_BUILD "bin\llama-server.exe"
$BIN_LOCAL   = Join-Path $ROOT "bin\llama-server.exe"

$PACKAGE_NAME = "ATLAS-$Version-windows-x64"
$DIST_DIR     = Join-Path $ROOT "dist"
$STAGE_DIR    = Join-Path $DIST_DIR "staging\$PACKAGE_NAME"
$ZIP_PATH     = Join-Path $DIST_DIR "$PACKAGE_NAME.zip"
$SHA_PATH     = "$ZIP_PATH.sha256"

if (-not $SkipBuild) {
    Write-Host "[package] Building Rust release binaries (locked)..."
    & cargo build --release --offline --locked --manifest-path $MANIFEST `
        -p atlas-launcher -p atlas-desktop -p atlas-monitor -p atlas-setup
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[package] Offline build failed; retrying once with network (--locked)..."
        & cargo build --release --locked --manifest-path $MANIFEST `
            -p atlas-launcher -p atlas-desktop -p atlas-monitor -p atlas-setup
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    }

    # GPU: build the Vulkan backend whenever the Vulkan SDK is present. Vulkan runs on AMD,
    # NVIDIA and Intel GPUs alike, and llama-server then picks the GPU on its own at start
    # (all layers offloaded by default) and falls back to the CPU on machines without one.
    # A CPU-only build lists no devices at all and leaves the GPU idle.
    $vulkan = [bool]$env:VULKAN_SDK -or [bool](Get-Command glslc -ErrorAction SilentlyContinue)
    $gpuFlags = @()
    if ($vulkan) {
        $gpuFlags = @("-DGGML_VULKAN=ON")
        Write-Host "[package] Vulkan SDK found - llama-server is built with GPU (Vulkan) support"
        $cache = Join-Path $LLAMA_BUILD "CMakeCache.txt"
        if ((Test-Path $cache) -and -not (Select-String -Path $cache -Pattern "GGML_VULKAN:BOOL=ON" -Quiet)) {
            Write-Host "[package] existing llama.cpp build is CPU-only - rebuilding with Vulkan"
            Remove-Item -LiteralPath $LLAMA_EXE -Force -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath $cache -Force
        }
    } else {
        Write-Warning "[package] no Vulkan SDK (VULKAN_SDK / glslc) - llama-server will be CPU-only. Install https://vulkan.lunarg.com/sdk/home for GPU support."
    }

    if (-not (Test-Path $LLAMA_EXE) -and -not ((-not $vulkan) -and (Test-Path $BIN_LOCAL))) {
        if (-not (Test-Path (Join-Path $LLAMA_SRC "CMakeLists.txt"))) {
            throw "tools\llama.cpp is missing. Clone https://github.com/ggml-org/llama.cpp.git into tools\llama.cpp first."
        }
        $gcc = Get-Command gcc -ErrorAction SilentlyContinue
        if ($gcc -and $gcc.Source.Contains(" ")) {
            throw "MinGW gcc is at '$($gcc.Source)' - its linker fails on paths with spaces. Put MinGW in a folder without spaces (e.g. C:\mingw64) and first in PATH."
        }
        Write-Host "[package] Building portable Windows x64 llama-server.exe..."
        & cmake -S $LLAMA_SRC -B $LLAMA_BUILD -G Ninja `
            -DCMAKE_BUILD_TYPE=Release `
            -DBUILD_SHARED_LIBS=OFF `
            -DGGML_NATIVE=OFF `
            -DLLAMA_BUILD_TESTS=OFF `
            -DLLAMA_BUILD_EXAMPLES=OFF `
            -DLLAMA_BUILD_SERVER=ON `
            -DLLAMA_CURL=OFF `
            @gpuFlags `
            "-DCMAKE_C_FLAGS=-D_WIN32_WINNT=0x0A00" `
            "-DCMAKE_CXX_FLAGS=-D_WIN32_WINNT=0x0A00" `
            "-DCMAKE_EXE_LINKER_FLAGS=-static-libgcc -static-libstdc++ -Wl,-Bstatic -lwinpthread -Wl,-Bdynamic"
        if ($LASTEXITCODE -ne 0) { throw "cmake configure failed" }
        & cmake --build $LLAMA_BUILD --target llama-server -j
        if ($LASTEXITCODE -ne 0) { throw "cmake build failed" }
    }
}

$llamaSource = if (Test-Path $LLAMA_EXE) {
    $LLAMA_EXE
} elseif (Test-Path (Join-Path $LLAMA_BUILD "bin\Release\llama-server.exe")) {
    Join-Path $LLAMA_BUILD "bin\Release\llama-server.exe"
} elseif (Test-Path $BIN_LOCAL) {
    $BIN_LOCAL
} else {
    throw "llama-server.exe not found in $LLAMA_BUILD or $BIN_LOCAL"
}

$requiredBins = @(
    "atlas.exe",
    "atlas-desktop.exe",
    "atlas-monitor.exe",
    "atlas-setup.exe"
)
foreach ($bin in $requiredBins) {
    $full = Join-Path $RELEASE_DIR $bin
    if (-not (Test-Path $full)) {
        throw "Missing release binary: $full"
    }
}

Write-Host "[package] Staging $PACKAGE_NAME..."
if (Test-Path $STAGE_DIR) {
    Remove-Item -Recurse -Force $STAGE_DIR
}
New-Item -ItemType Directory -Force -Path (Join-Path $STAGE_DIR "bin") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $STAGE_DIR "data") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $STAGE_DIR "models") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $STAGE_DIR "public\vendor") | Out-Null

# Launcher scripts & legal/docs
foreach ($file in @("ATLAS.bat", "ATLAS.ps1", "run.ps1", "LICENSE", "NOTICE", "THIRD-PARTY.md", "README.md")) {
    $src = Join-Path $ROOT $file
    if (Test-Path $src) {
        Copy-Item -LiteralPath $src -Destination (Join-Path $STAGE_DIR $file)
    }
}

# Compiled Rust binaries + llama-server.exe
foreach ($bin in $requiredBins) {
    Copy-Item -LiteralPath (Join-Path $RELEASE_DIR $bin) -Destination (Join-Path $STAGE_DIR "bin\$bin")
}
Copy-Item -LiteralPath $llamaSource -Destination (Join-Path $STAGE_DIR "bin\llama-server.exe")

# atlas-desktop.exe (wry) links WebView2Loader.dll dynamically; without it the window dies at
# start with 0xC0000135 (STATUS_DLL_NOT_FOUND). webview2-com-sys drops it beside the release
# binaries; fall back to the crate copy in the cargo registry.
$wv2 = Join-Path $RELEASE_DIR "WebView2Loader.dll"
if (-not (Test-Path $wv2)) {
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $wv2 = Get-ChildItem -Path (Join-Path $cargoHome "registry\src") -Recurse -Filter "WebView2Loader.dll" -ErrorAction SilentlyContinue |
        Where-Object { $_.Directory.Name -eq "x64" } | Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $wv2) { throw "WebView2Loader.dll (x64) not found - atlas-desktop.exe cannot start without it" }
Copy-Item -LiteralPath $wv2 -Destination (Join-Path $STAGE_DIR "bin\WebView2Loader.dll")

# Copy any sibling DLLs beside llama-server.exe (if dynamically linked)
$llamaDir = Split-Path -Parent $llamaSource
Get-ChildItem -Path $llamaDir -Filter "*.dll" -ErrorAction SilentlyContinue | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $STAGE_DIR "bin\$($_.Name)")
}

# Copy any required MinGW runtime DLLs (direct + transitive, e.g. libgomp-1.dll -> libgcc_s_seh-1.dll)
# so llama-server.exe and Rust binaries run on clean Windows 11 machines with zero dev tools.
$gccCmd = Get-Command gcc -ErrorAction SilentlyContinue
$objdumpCmd = Get-Command objdump -ErrorAction SilentlyContinue
if ($gccCmd -and $objdumpCmd) {
    $mingwBin = Split-Path -Parent $gccCmd.Source
    $queue = [System.Collections.Generic.Queue[string]]::new()
    Get-ChildItem -Path (Join-Path $STAGE_DIR "bin") -Filter "*.exe" | ForEach-Object {
        $queue.Enqueue($_.FullName)
    }
    $visited = @{}
    $neededDlls = @{}
    while ($queue.Count -gt 0) {
        $binary = $queue.Dequeue()
        if ($visited.ContainsKey($binary)) { continue }
        $visited[$binary] = $true
        $imports = & $objdumpCmd.Source -p $binary | Select-String "DLL Name:"
        foreach ($line in $imports) {
            if ($line.Line -match "DLL Name:\s+(\S+)") {
                $dll = $Matches[1]
                $candidate = Join-Path $mingwBin $dll
                if ((Test-Path $candidate) -and (-not $neededDlls.ContainsKey($dll))) {
                    $neededDlls[$dll] = $candidate
                    $queue.Enqueue($candidate)
                }
            }
        }
    }
    foreach ($entry in $neededDlls.GetEnumerator()) {
        Write-Host "[package] Bundling runtime DLL: $($entry.Key)"
        Copy-Item -LiteralPath $entry.Value -Destination (Join-Path $STAGE_DIR "bin\$($entry.Key)")
    }
}

# Runtime data & map assets (never include personal atlas.db / config.json / logs)
$countries = Join-Path $ROOT "data\countries.json"
if (Test-Path $countries) {
    Copy-Item -LiteralPath $countries -Destination (Join-Path $STAGE_DIR "data\countries.json")
}
$geojson = Join-Path $ROOT "public\vendor\ne_50m_countries.geojson"
if (-not (Test-Path $geojson)) {
    throw "Missing required map outlines: $geojson"
}
Copy-Item -LiteralPath $geojson -Destination (Join-Path $STAGE_DIR "public\vendor\ne_50m_countries.geojson")
Set-Content -LiteralPath (Join-Path $STAGE_DIR "models\.gitkeep") -Value ""

# Create zip archive
New-Item -ItemType Directory -Force -Path $DIST_DIR | Out-Null
if (Test-Path $ZIP_PATH) { Remove-Item -Force $ZIP_PATH }
Write-Host "[package] Compressing $ZIP_PATH..."
Compress-Archive -Path $STAGE_DIR -DestinationPath $ZIP_PATH -CompressionLevel Optimal

$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $ZIP_PATH).Hash.ToLowerInvariant()
Set-Content -LiteralPath $SHA_PATH -Value "$hash  $PACKAGE_NAME.zip" -Encoding Ascii

$sizeMB = [math]::Round(((Get-Item -LiteralPath $ZIP_PATH).Length / 1MB), 2)
Write-Host "[package] Done: $ZIP_PATH ($sizeMB MB)"
Write-Host "[package] SHA-256: $hash"
