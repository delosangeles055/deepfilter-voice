# Builds DeepFilterVoice.dll (64-bit VST2) into dist\.
#
# Usage:  powershell -ExecutionPolicy Bypass -File build.ps1 [cargo args]
#         (no args = release build + copy to dist\DeepFilterVoice.dll)
#
# Needs (see README "Building"):
#   - Rust, x86_64-pc-windows-gnu toolchain, with the llvm-tools component.
#     Either installed normally, or kept inside this folder in rust\ (then
#     RUSTUP_HOME/CARGO_HOME are pointed there automatically).
#   - llvm-mingw unzipped into tools\llvm-mingw-*\  (C compiler for tract's
#     assembly kernels).
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

if (Test-Path "$root\rust\rustup") {
    $env:RUSTUP_HOME = "$root\rust\rustup"
    $env:CARGO_HOME = "$root\rust\cargo"
    $env:Path = "$root\rust\cargo\bin;$env:Path"
}
$env:CARGO_TARGET_DIR = "$root\target"

$sysroot = (& rustc --print sysroot).Trim()
$rustbin = "$sysroot\lib\rustlib\x86_64-pc-windows-gnu\bin"
$mingw = Get-ChildItem "$root\tools" -Directory -Filter 'llvm-mingw-*' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $mingw) { throw "llvm-mingw not found in $root\tools (see README)" }
$mg = "$($mingw.FullName)\bin"

# Rust's bundled GNU dlltool can't run without an assembler, so put LLVM's
# dlltool (llvm-ar under another name) first on PATH.
$dlltoolDir = "$root\tools\bin"
if (-not (Test-Path "$dlltoolDir\dlltool.exe")) {
    if (-not (Test-Path "$rustbin\llvm-ar.exe")) { throw "llvm-ar not found: run 'rustup component add llvm-tools'" }
    New-Item -ItemType Directory -Force $dlltoolDir | Out-Null
    Copy-Item "$rustbin\llvm-ar.exe" "$dlltoolDir\dlltool.exe"
}

# llvm-mingw goes last on PATH so Rust keeps using its own bundled linker;
# llvm-mingw is only used as the C compiler.
$env:Path = "$dlltoolDir;$env:Path;$mg"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "$rustbin\self-contained\x86_64-w64-mingw32-gcc.exe"
$env:CC_x86_64_pc_windows_gnu = "$mg\x86_64-w64-mingw32-clang.exe"
$env:AR_x86_64_pc_windows_gnu = "$mg\llvm-ar.exe"

Set-Location "$root\deepfilter-vst"
$ErrorActionPreference = 'Continue'
if ($args.Count -gt 0) { cargo @args } else { cargo build --release }
$code = $LASTEXITCODE
if ($code -eq 0 -and $args.Count -eq 0) {
    New-Item -ItemType Directory -Force "$root\dist" | Out-Null
    $out = "$root\dist\DeepFilterVoice.dll"
    # A host (e.g. the Equalizer APO editor) may have the old file open:
    # a loaded DLL can still be renamed, so move it aside first.
    if (Test-Path $out) {
        try { Remove-Item $out -ErrorAction Stop }
        catch { Rename-Item $out ("DeepFilterVoice.old{0}.dll" -f (Get-Date -Format HHmmss)) }
    }
    Copy-Item "$root\target\release\deepfilter_vst.dll" $out
    Write-Host "Built $out"
}
exit $code
