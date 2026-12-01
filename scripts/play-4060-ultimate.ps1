<#
.SYNOPSIS
    Victory-X RTX 4060 8GB Launcher — Exact 1920x1080, DLSS 4 (Preset K), DLSS 3 Frame Gen 2x, Native RT, Mouse Look, 16GB RAM Safe.

.DESCRIPTION
    Unified build combining:
      - Kemerd/VIctory-NVIDIA-RT (Wave32 shaders, NVIDIA Streamline DLSS 4 + Frame Gen 2x, Native RT, F1 menu)
      - fxceless/victory-fork (lock-free dynamic slot wait, non-blocking CS_RaytracingResolve, 8192 RT page budget)
      - Yaekai/victory-scarlett-3070 (face-safe BC3<=1024px mip-drop, 8GB VRAM tuning)
      - Victory-X 8GB/16GB Armor & UX:
          * Zero-OOM WDDM NON_LOCAL shared GPU memory manager + HostHeap::release leak fix
          * Async post-send host command-list recycling (VICTORY_ASYNC_LAND=1)
          * Clean visual-safe shader path (zero missing faces / floating teeth / exploded triangles)
          * Top-right RTSS-style Pro RTX HUD (NVML GPU %/temp/clock/VRAM + CPU/RAM + FPS + frametime graph)
          * Full Mouse Camera Look (raw input + center-warp fallback, LMB=RT, RMB=LT, MMB=RS)
          * Mouse-clickable F1 Settings Menu (hover, left/right click, scroll wheel, 11-step live sensitivity)
          * Single-instance launch guard (prevents double-click from spawning two games)

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File "D:\victory-4060-ultimate\scripts\play-4060-ultimate.ps1"
    powershell -ExecutionPolicy Bypass -File "D:\victory-4060-ultimate\scripts\play-4060-ultimate.ps1" -Preset Balanced
    powershell -ExecutionPolicy Bypass -File "D:\victory-4060-ultimate\scripts\play-4060-ultimate.ps1" -Preset Quality
    powershell -ExecutionPolicy Bypass -File "D:\victory-4060-ultimate\scripts\play-4060-ultimate.ps1" -Preset RayTracing
#>
param(
    [string]$GameExe = "D:\gta 6\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe",
    [ValidateSet("Balanced", "Quality", "MaxFPS", "RayTracing", "Quality1440")]
    [string]$Preset = "MaxFPS",   # v0.8.2 tier for <10 GB cards: DLSS Performance (foxhound 7281175)
    [string]$CacheDir = "D:\victory-cache-rtx",
    [string]$DataDir = "D:\victory-4060-data",
    [string]$StreamlineDir = "",
    [ValidateSet("default", "j", "k", "l", "m")]
    [string]$DlssPreset = "k",
    [ValidateRange(1, 1000)]
    [int]$FpsCap = 30,   # steady 30 fps recommended (foxhound 8550b9f); 60 stays an explicit choice
    [switch]$RayTracing,
    [switch]$FrameGen,
    [switch]$NoFrameGen,
    [switch]$NoDlss,
    [switch]$Borderless,
    [switch]$StatsPanel,
    [switch]$NoFpsLine,
    [switch]$Warm,
    [switch]$PrecompileShaders,
    [switch]$OnlyPrecompile,
    [switch]$NoPrecompile,
    [switch]$LogInfo,
    [switch]$IgnoreMenuFile,
    [switch]$FromMenu,
    [switch]$AllowMultiple,
    # opt-in test switch for tiled resources tier 2 (off by default on 16 GB RAM).
    [switch]$LevelsOnDemand,
    # runs the diagnostics build (target\diag) instead of the release one, with the
    # periodic memory line (copystat.rs log_memory) in the log. that line says what
    # holds the pc-side gpu memory that fills up and ends runs; the release build
    # does not print it. off unless given.
    [switch]$Diag,
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Exe  = Join-Path $Root $(if ($Diag) { "target\diag\victory.exe" } else { "target\release\victory.exe" })

if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    if ($Diag) { throw "Diagnostics binary not found at $Exe. Build it with: cargo build --profile diag -p victory --features diagnostics" }
    throw "Release binary not found at $Exe. Build it with: cargo build --release --bin victory"
}
if (-not (Test-Path -LiteralPath $GameExe -PathType Leaf)) {
    throw "Game executable not found at $GameExe. Pass -GameExe 'D:\path\to\game_scarlett_master.exe'."
}

# Single-instance guard: prevents double-clicking the desktop icon twice from launching two
# copies of GTA VI at once (which would exhaust 16 GB RAM and drop FPS to 0).
$LaunchMutex = $null
if (-not $AllowMultiple -and -not $OnlyPrecompile -and -not $Warm) {
    $createdNew = $false
    $LaunchMutex = New-Object System.Threading.Mutex($true, "Local\Victory4060RTXSingleInstance", [ref]$createdNew)
    $existing = Get-Process -Name "victory" -ErrorAction SilentlyContinue
    if (-not $createdNew -or $existing) {
        Write-Host "GTA VI (Victory-X) is already running! Bringing existing game window to front..." -ForegroundColor Yellow
        if ($existing) {
            try {
                Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class FocusExisting {
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
}
"@ -ErrorAction SilentlyContinue
                $hwnd = ($existing | Select-Object -First 1).MainWindowHandle
                if ($hwnd -ne [IntPtr]::Zero) {
                    [FocusExisting]::ShowWindow($hwnd, 9) | Out-Null
                    [FocusExisting]::SetForegroundWindow($hwnd) | Out-Null
                }
            } catch {}
        }
        if ($LaunchMutex) {
            if ($createdNew) { $LaunchMutex.ReleaseMutex() }
            $LaunchMutex.Dispose()
        }
        Start-Sleep -Seconds 2
        exit 0
    }
}

if (-not $StreamlineDir) {
    $StreamlineDir = Join-Path $Root "nvidia-sdk\Streamline\bin\x64"
}
$GameDir = Split-Path -Parent (Resolve-Path -LiteralPath $GameExe)
$LogsDir = Join-Path $DataDir "logs"
New-Item -ItemType Directory -Force -Path $CacheDir, $DataDir, $LogsDir | Out-Null

# Optional F1 in-game menu persistence file
$MenuFile = Join-Path $Root "victory-4060-settings.txt"
$Menu = [ordered]@{}
if (-not $IgnoreMenuFile -and (Test-Path -LiteralPath $MenuFile)) {
    foreach ($line in Get-Content -LiteralPath $MenuFile) {
        if ($line -match '^\s*(VICTORY_[A-Z0-9_]+)\s*=(.*)$') {
            $Menu[$Matches[1]] = $Matches[2].Trim()
        }
    }
}

$UseRT    = $RayTracing.IsPresent -or ($Preset -eq "RayTracing")
$Console  = "series-s"
$ResLabel = "1920x1080"
$MenuRes  = "1440"

switch ($Preset) {
    "Balanced" {
        $DlssMode   = "balanced"
        $MipDrop    = "1"
        $MipDropMin = "2048"
        $TexRoomPct = "84"
        $PresetNote = "Exact 1920x1080 | DLSS 4 Preset K Balanced, native (no FG), stable 8GB VRAM"
    }
    "Quality" {
        $DlssMode   = "quality"
        $MipDrop    = "1"
        $MipDropMin = "2048"
        $TexRoomPct = "84"
        $PresetNote = "Exact 1920x1080 | DLSS 4 Preset K Quality, native (no FG), crisp 1080p"
    }
    "MaxFPS" {
        $DlssMode   = "performance"
        $MipDrop    = "1"
        $MipDropMin = "2048"
        $TexRoomPct = "84"
        $PresetNote = "Exact 1920x1080 | DLSS 4 Preset K Performance, native (highest real FPS)"
    }
    "RayTracing" {
        $DlssMode   = "balanced"
        $MipDrop    = "1"
        $MipDropMin = "1024"
        $TexRoomPct = "75"
        $PresetNote = "Exact 1920x1080 | Native RT (BVH + RT Native) + DLSS 4 Preset K Balanced"
    }
    "Quality1440" {
        $Console    = "series-x"
        $ResLabel   = "Series X 2560x1440 -> 1920x1080 window"
        $DlssMode   = "performance"
        $MipDrop    = "1"
        $MipDropMin = "2048"
        $TexRoomPct = "78"
        $PresetNote = "Series X 1440p + DLSS 4 Performance (1280x720 internal) | sharp Series X textures + safe 8 GB VRAM"
    }
}

# Frame Gen 2x is OFF by default on 8 GB cards: enabling FG pushed VRAM to 6,999 MB (97.4%)
# and halved native FPS from ~18 to 8-11 FPS with >100 ms Streamline skips. Pass -FrameGen to opt in.
$UseFrameGen = $FrameGen.IsPresent -and (-not $NoFrameGen.IsPresent)
$FrameGenX   = if ($UseFrameGen) { 2 } else { 0 }
$UseDlss     = -not $NoDlss.IsPresent
$FpsWanted   = $FpsCap
$HudMode     = if ($StatsPanel) { "tech" } elseif ($NoFpsLine) { "off" } else { "pro" }
$MouseLook   = "1"
$MouseSens   = "150"
$MouseInvert = "0"

# Respect F1 menu saved changes (always honored on -FromMenu restart or when -Preset wasn't explicitly forced)
$HonorMenu = $FromMenu.IsPresent -or (-not $PSBoundParameters.ContainsKey("Preset"))
if ($Menu.Contains("VICTORY_MENU_CONSOLE") -and $HonorMenu) {
    if ($Menu["VICTORY_MENU_CONSOLE"] -in "series-s", "series-x") { $Console = $Menu["VICTORY_MENU_CONSOLE"] }
}
if ($Menu.Contains("VICTORY_MENU_DLSS") -and $HonorMenu -and -not $NoDlss) {
    if ($Menu["VICTORY_MENU_DLSS"] -eq "off") { $UseDlss = $false }
    elseif ($Menu["VICTORY_MENU_DLSS"] -in "dlaa", "quality", "balanced", "performance") {
        $UseDlss = $true; $DlssMode = $Menu["VICTORY_MENU_DLSS"]
    }
}
if ($Menu.Contains("VICTORY_DLSS_PRESET") -and ($FromMenu -or -not $PSBoundParameters.ContainsKey("DlssPreset"))) {
    $DlssPreset = $Menu["VICTORY_DLSS_PRESET"]
}
if ($Menu.Contains("VICTORY_MENU_FRAMEGEN") -and $FromMenu -and -not $PSBoundParameters.ContainsKey("NoFrameGen")) {
    $UseFrameGen = $Menu["VICTORY_MENU_FRAMEGEN"] -match '^[1-6]$'
    $FrameGenX   = if ($Menu["VICTORY_MENU_FRAMEGEN"] -match '^[2-6]$') { [int]$Menu["VICTORY_MENU_FRAMEGEN"] } elseif ($UseFrameGen) { 2 } else { 0 }
}
if ($Menu.Contains("VICTORY_MENU_RT") -and ($FromMenu -or (-not $PSBoundParameters.ContainsKey("RayTracing") -and -not $PSBoundParameters.ContainsKey("Preset")))) {
    $UseRT = $Menu["VICTORY_MENU_RT"] -eq "1"
    if ($UseRT) { $TexRoomPct = "70" }
}
if ($Menu.Contains("VICTORY_MENU_FPS") -and ($FromMenu -or -not $PSBoundParameters.ContainsKey("FpsCap"))) {
    if ($Menu["VICTORY_MENU_FPS"] -match '^\d+$' -and [int]$Menu["VICTORY_MENU_FPS"] -ge 1 -and [int]$Menu["VICTORY_MENU_FPS"] -le 1000) {
        $FpsWanted = [int]$Menu["VICTORY_MENU_FPS"]
    }
}
if ($Menu.Contains("VICTORY_HUD") -and -not $StatsPanel -and -not $NoFpsLine) {
    $HudMode = $Menu["VICTORY_HUD"]
}
if ($Menu.Contains("VICTORY_MOUSE_LOOK"))   { $MouseLook   = $Menu["VICTORY_MOUSE_LOOK"] }
if ($Menu.Contains("VICTORY_MOUSE_SENS"))   { $MouseSens   = $Menu["VICTORY_MOUSE_SENS"] }
if ($Menu.Contains("VICTORY_MOUSE_INVERT")) { $MouseInvert = $Menu["VICTORY_MOUSE_INVERT"] }

# Auto-fetch NVIDIA Streamline SDK once if missing and DLSS is requested
if ($UseDlss -and -not (Test-Path -LiteralPath (Join-Path $StreamlineDir "sl.interposer.dll") -PathType Leaf)) {
    $SdkScript = Join-Path $PSScriptRoot "get-nvidia-sdks.ps1"
    if (Test-Path -LiteralPath $SdkScript -PathType Leaf) {
        Write-Host "Downloading NVIDIA Streamline DLSS / Frame Gen SDK (one-time, ~70 MB)..." -ForegroundColor Cyan
        try { & $SdkScript } catch { Write-Warning "Streamline download failed: $($_.Exception.Message). Continuing without DLSS." }
    }
}
$HaveStreamline = Test-Path -LiteralPath (Join-Path $StreamlineDir "sl.interposer.dll") -PathType Leaf
if ($UseDlss -and -not $HaveStreamline) {
    Write-Warning "NVIDIA Streamline DLLs not found at $StreamlineDir; running with title upscaler."
    $UseDlss = $false
    $UseFrameGen = $false
}

$Hags = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers" -Name HwSchMode -ErrorAction SilentlyContinue).HwSchMode
if ($UseFrameGen -and $Hags -ne 2) {
    Write-Warning "Windows Hardware-Accelerated GPU Scheduling (HAGS) is OFF. Enable it in Settings > System > Display > Graphics > Default graphics settings for DLSS 3 Frame Generation."
}

# Balanced CPU thread pool sizing: 6 thin threads avoids starving victory-submit on 16-thread CPUs
# (measured 50.2 ms at 6 vs 63.1 ms at 12 on RTX 4060) and pairs with VICTORY_LANE_CORE=1.
$Cpus = [Environment]::ProcessorCount
$ThinThreads  = if ($Cpus -ge 12) { "6" } else { "4" }
$UnderThreads = if ($Cpus -ge 16) { "8" }  elseif ($Cpus -ge 12) { "6" } else { "4" }
$LandThreads  = if ($Cpus -ge 16) { "6" }  else { "4" }

# Clear any stale VICTORY_* environment variables for deterministic launches
Get-ChildItem Env:VICTORY_* -ErrorAction SilentlyContinue | ForEach-Object { Remove-Item "Env:$($_.Name)" }

$Settings = [ordered]@{
    VICTORY_GAME_DIR                             = $GameDir
    VICTORY_CACHE_DIR                            = $CacheDir
    VICTORY_DATA_DIR                             = $DataDir
    VICTORY_LOG                                  = $(if ($Diag) { "warn,victory_gpu::host=info,victory_gpu::copystat=info,victory_gpu::shadow=info,victory_gpu::residency=info,victory_gpu::streamline=info" } elseif ($LogInfo) { "warn,victory_gpu::host=info,victory_gpu::streamline=info,victory_gpu::residency=info,victory_gpu::memory=info,victory_gpu::mouse=info" } else { "warn,victory_gpu::streamline=info,victory_gpu::mouse=info,victory_gpu::residency=info" })
    VICTORY_HOST_WAVE                            = "32"
    VICTORY_WINDOW_SIZE                          = "1920x1080"
    VICTORY_DISPLAY_MODE                         = "1920x1080"
    VICTORY_DYNAMIC_SLOTS                        = "393216"
    VICTORY_RTV_RING                             = "65536"
    VICTORY_FRAME_INTERVAL_US                    = [string][int][math]::Round(1000000 / $FpsWanted)
    VICTORY_HUD                                  = $HudMode
    VICTORY_FPS_LINE                             = $(if ($NoFpsLine) { "0" } else { "1" })
    VICTORY_PANEL                                = $(if ($HudMode -eq "tech") { "1" } else { "0" })
    VICTORY_MOUSE_LOOK                           = $MouseLook
    VICTORY_MOUSE_SENS                           = $MouseSens
    VICTORY_MOUSE_INVERT                         = $MouseInvert
    VICTORY_MOUSE_SMOOTH                         = "1"
    # 60%-keyboard friendly D-Pad defaults (1=Up, 2=Down, 3=Left, 4=Right; rebindable in F1 menu)
    VICTORY_KEY_DPAD_UP                          = "1"
    VICTORY_KEY_DPAD_DOWN                        = "2"
    VICTORY_KEY_DPAD_LEFT                        = "3"
    VICTORY_KEY_DPAD_RIGHT                       = "4"
    VICTORY_PIPELINE_BOOK                        = "1"

    # Proven visually-safe speed stack (fast CPU copy-dedup ON; broken pipeline-pieces & shader-skip OFF!)
    VICTORY_THIN                                 = "1"
    VICTORY_THIN_BAKE                            = "2"
    VICTORY_THIN_THREADS                         = $ThinThreads
    VICTORY_UNDER_THREADS                        = $UnderThreads
    VICTORY_LAND_THREADS                         = $LandThreads
    VICTORY_PLACED_ORDER                         = "1"
    VICTORY_DYNAMIC_WAIT                         = "1"
    VICTORY_ASYNC_LAND                           = "1"
    VICTORY_SEND_THREAD                          = "1"
    VICTORY_STAGING_NO_ZERO                      = "1"
    VICTORY_FILES_BUFFERED                       = "1"
    VICTORY_TEXTURE_LOOK_ONCE                    = "1"
    VICTORY_SEND_COPIED_FIND                     = "1"
    VICTORY_DECLARE_ACROSS_LISTS                 = "1"
    VICTORY_REFRESH_PROBE_US                     = "300"
    VICTORY_REFRESH_PROBE_TEXTURES               = "1"
    VICTORY_REFRESH_SET                          = "1"
    VICTORY_TITLE_WRITE_RANGE                    = "1"
    VICTORY_UNDER_PARTS                          = "1"
    VICTORY_MEMORY_FRESH                         = "1"
    VICTORY_MEMORY_ARENAS_AHEAD                  = "1"
    VICTORY_MEMORY_QUIET                         = "1"
    VICTORY_MEMORY_LAND_SENT                     = "1"
    VICTORY_MEMORY_ASK_RUNS                      = "1"
    VICTORY_MEMORY_LEAN                          = "1"
    VICTORY_MEMORY_DIRTY                         = "1"
    VICTORY_MEMORY_BUFFER_FAULTS                 = "1"
    VICTORY_JOIN_PARTS                           = "8"
    VICTORY_RELAY                                = "2"
    VICTORY_RELAY_COPY                           = "1"
    VICTORY_WIDE_BACK                            = "1"
    VICTORY_CARD_REHASH_RUNS                     = "1"
    VICTORY_JOIN_COPIES                          = "1"
    VICTORY_CARD_STEPS                           = "2"
    VICTORY_CARD_AWAKE                           = "1"
    VICTORY_CARD_BUFFERS_MIN_KB                  = "64"
    # FoxHound lock-free write-fault & hot-guard speedups (already in our watch.rs)
    VICTORY_FAULT_UNLOCKED                       = "1"
    VICTORY_STORE_BESIDE                         = "1"
    VICTORY_GUARD_HOT                            = "50"
    VICTORY_INDIRECT_WINDOW                      = "1"
    VICTORY_INDIRECT_BATCH                       = "2"
    VICTORY_UPLOAD_AHEAD                         = "1"
    VICTORY_SHOW_AFTER                           = "1"
    VICTORY_MAP_THREADS                          = "1"
    VICTORY_PIPELINE_SAMPLER_TABLE               = "1"
    VICTORY_WC_NO_BACK                           = "1"
    VICTORY_WC_NO_BACK_MIN_KB                    = "1024"
    VICTORY_SOFT_VIEWS                           = "copies"
    VICTORY_TEXTURE_POOL                         = "1"
    VICTORY_RIPE_BLOCKS                          = "0"
    VICTORY_TEXTURE_NO_WAIT                      = "1"
    VICTORY_TEXTURE_CATCHUP                      = "1"
    VICTORY_TEXTURE_STAGE_MS                     = "16"
    # Tiled resources tier 2 levels on demand: off by default so 16 GB RAM is
    # never page-locked or starved; pass -LevelsOnDemand to A/B test it alone.
    VICTORY_LEVELS_ON_DEMAND                     = $(if ($LevelsOnDemand) { "1" } else { "0" })
    VICTORY_PRELUDE_UPLOADS                      = "1"
    VICTORY_SHOW_NEW_LATER                       = "1"
    VICTORY_POOL_SMALL                           = "0"
    VICTORY_TABLED_REREAD                        = "1"
    VICTORY_QUEUE_HOST_TEXTURES                  = "0"
    VICTORY_HEAP_SYNC_FIRST                      = "1"
    VICTORY_SYNC_IN_PLACE                        = "1"
    VICTORY_SPANS_QUICK                          = "1"
    VICTORY_SYNC_FINE                            = "1"
    VICTORY_HEAP_SYNC_AT_SUBMIT                  = "1"
    VICTORY_EARLY_DEPTH                          = "1"
    # Only skip heat-haze; keep the face-relocation compute shader enabled so character faces stay intact in close-ups.
    VICTORY_LEAVE_OUT                            = "731a39171b568298"

    # Anti-crash & smooth frame pacing (disarm GTA VI's 30s stall watchdog + cap ownerless view leak)
    VICTORY_NO_WATCHDOG                          = "1"
    VICTORY_OWNERLESS_VIEWS                      = "262144"

    # Balance smooth frame pacing with complete character/world shaders:
    # 8 below-normal pipeline workers (engine default on 16-thread 16 GB PC) drain queued
    # pipelines ~2.7x faster than 3, while 100 ms / 150 ms wait budgets prevent 500 ms stalls.
    VICTORY_PIPELINE_WAIT_MS                     = "100"
    VICTORY_SCREEN_WAIT_MS                       = "150"
    VICTORY_PIPELINE_WORKERS                     = "8"

    # 8 GB VRAM + 16 GB System RAM tuning (proven 4-min clean profile, zero OOM / zero INVALID_CALL)
    VICTORY_TEXTURE_MIP_DROP                     = $MipDrop
    VICTORY_TEXTURE_MIP_DROP_MIN_SIZE            = $MipDropMin
    VICTORY_TEXTURE_ROOM_PERCENT                 = $TexRoomPct
    VICTORY_ROOM_REAL                            = "1"
    VICTORY_BAKE_ROOM                            = "1"
    # VICTORY_VRAM_CAP_MB and VICTORY_SHARED_CAP_MB are deliberately not set. run
    # 20261128-233142 had them at 5632 / 2048: the card sat at 5.7 GB and shared memory
    # still climbed to 5.4 GB within two minutes, so both caps stood exceeded the whole
    # run. over a cap the layer admits no new textures and evicts anything idle 1.5 s
    # every 250 ms, which showed as green/rainbow noise on walls and ~16 fps. what fills
    # shared memory is not the textures the caps evict, so they cannot hold it down.
    VICTORY_CARD_ROOM_FOR_TARGETS_MB             = "1536"
    VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS      = "15000"
    VICTORY_BAKE_TEXTURES_MS                     = "10000"
    VICTORY_WAIT_RESIDENT                        = "0"
    VICTORY_CARD_BUFFERS_MB                      = "1024"
    # Keep the shadow-mirror cap and in-place placement off by default so 16 GB
    # RAM is never page-locked or starved; pass -More overrides to A/B test.
    VICTORY_SHADOW_SHARED_MB                     = "0"
    VICTORY_INPLACE                              = "0"
    VICTORY_CARD_WINDOWS_MB                      = "512"
    VICTORY_WINDOW_KB                            = "256"
    VICTORY_WINDOW_TAILS                         = "1"
    VICTORY_WINDOW_COVERED                       = "1"
    VICTORY_WINDOW_MERGE                         = "1"
    VICTORY_BUFFER_SLOT_UNMAP                    = "1"
    VICTORY_BUFFER_SLOT_REHOME                   = "1"
    VICTORY_E5_TARGETS                           = "r11g11b10"
    VICTORY_BURY_ASIDE                           = "1"
    VICTORY_LANE_CORE                            = "1"
    VICTORY_WORKING_SET_MB                       = "15000"
    VICTORY_HEAP_TRIM_S                          = "60"
    VICTORY_STAGING_REST_MS                      = "250"
    # Off: with "1" the run of 2026-11-30 (porch and indoor) showed shared memory
    # still at 4.8-5.7 GB, so idle staging was not what holds it, and letting idle
    # staging go after a second left a dark green patch on Jason's neck: the bake
    # reads back a staging buffer it staged some time before. Turn it on only to
    # measure staging by itself.
    VICTORY_STAGE_HELD                           = "0"
    # One line a second saying where shared GPU memory is: staging of title
    # textures, blocks kept, tiles of levels on demand, host copies, the
    # title's page pool, shared buffers. "0" or unset turns the line off.
    VICTORY_MEMORY_BREAKDOWN                     = "1"
    # Lists hand their upload buffers back for the next list of the same size
    # instead of making and freeing one per copy: with VICTORY_CARD_STEPS=2 the
    # run of 2026-11-30 made 46,474 shared buffers (14,719 MB) and shared GPU
    # memory peaked at 5,525 MB. VICTORY_UPLOAD_POOL_MB caps what is kept.
    VICTORY_UPLOAD_POOL                          = "1"
    VICTORY_UPLOAD_POOL_MB                       = "256"
    # v0.8.2: the water's tiled light no longer leaves dark blocks on 32-lane
    # NVIDIA waves, so its lighting is on again (foxhound 7281175).
    VICTORY_WATER_LIGHT                           = "1"
    # Small UAV-only textures (<=1 MiB, e.g. the 175 KiB terrain virtual texture
    # page table) get their host copies when their views are written to the heap
    # so ground beside water does not sample page 0 (~1.9 MiB total; foxhound 39e33eb).
    VICTORY_UNORDERED_NOW_KB                      = "1024"
    VICTORY_SEND_SPARE_MB                        = "16"
    VICTORY_BURY_LAG                             = "8"
}

if ($Console -eq "series-x") {
    # Keep proven 2560x1440 Series X patch (avoids the 1080p scanout-pool assert at +0x56a2afd)
    # and trim card buffer/window budgets so Series X textures stay well below 7.0 GB VRAM.
    $Settings.VICTORY_NATIVE_1440P    = "1"
    $Settings.VICTORY_CARD_BUFFERS_MB = "768"
    $Settings.VICTORY_CARD_WINDOWS_MB = "256"
}

if ($UseDlss) {
    $Settings.VICTORY_DLSS           = "1"
    $Settings.VICTORY_DLSS_LIVE      = "1"
    $Settings.VICTORY_DLSS_MODE      = $DlssMode
    if ($DlssPreset) { $Settings.VICTORY_DLSS_PRESET = $DlssPreset }
    $Settings.VICTORY_STREAMLINE_DIR = $StreamlineDir
    # Let Streamline's common plugin observe Present() when DLSS runs without
    # Frame Gen (slUpgradeInterface on the swap chain) so retired DLSS resources
    # are garbage-collected and presentCommon() errors stop. No-op when FG is on.
    $Settings.VICTORY_STREAMLINE_PRESENT = "1"
    # Only load Streamline's Frame Generation swapchain proxy when Frame Gen is enabled
    # (saves ~1.5 GB RAM/VRAM and avoids unfocused proxy pacing when user turns FG off).
    # NOTE: Do NOT set VICTORY_REFLEX=boost (adds 71 ms/frame sleep). Streamline enables Reflex automatically for FG.
    if ($UseFrameGen -and $FrameGenX -ge 2) {
        $Settings.VICTORY_FRAMEGEN   = "1"
        $Settings.VICTORY_FRAMEGEN_X = [string]$FrameGenX
    }
} else {
    $Settings.VICTORY_DLSS_LIVE      = "0"
}

if ($UseRT) {
    $Settings.VICTORY_BVH_BUILDER = "1"
    $Settings.VICTORY_RT_NATIVE   = "1"
} else {
    # Natural ambient lighting stand-in (VIctory-NVIDIA / hotscarlett defaults):
    # leaving VICTORY_AMBIENT_SPECULAR off eliminates fake glowing white/blue indoor
    # reflections while keeping outdoor shadows bright and readable.
    $Settings.VICTORY_AMBIENT      = "0.8"
    $Settings.VICTORY_AMBIENT_AIR  = "1.5"
}

if ($Borderless) {
    $Settings.VICTORY_FULLSCREEN = "1"
}

# Apply non-menu custom switches saved in F1 menu, then explicit -More overrides
foreach ($k in $Menu.Keys) {
    if ($k -like "VICTORY_MENU_*") { continue }
    if ($Menu[$k]) { $Settings[$k] = $Menu[$k] } else { $Settings.Remove($k) }
}
foreach ($k in $More.Keys) {
    $Settings[$k] = [string]$More[$k]
}

# Wire F1 in-game settings menu so saves & restarts come back cleanly to this launcher
$Settings.VICTORY_MENU_CONSOLE  = $Console
$Settings.VICTORY_MENU_RES      = $MenuRes
$Settings.VICTORY_MENU_DLSS     = if ($Settings.VICTORY_DLSS -eq "1") { $DlssMode } else { "off" }
$Settings.VICTORY_MENU_FRAMEGEN = if ($Settings.VICTORY_FRAMEGEN -eq "1") { [string]$Settings.VICTORY_FRAMEGEN_X } else { "0" }
$Settings.VICTORY_MENU_RT       = if ($UseRT) { "1" } else { "0" }
$Settings.VICTORY_MENU_FPS      = [string]$FpsWanted
$Settings.VICTORY_MENU_FILE     = $MenuFile
$Settings.VICTORY_MENU_PLAY     = $MyInvocation.MyCommand.Path
$Settings.VICTORY_MENU_ARGS     = "-FromMenu -Preset $Preset -GameExe '$($GameExe -replace "'", "''")' -CacheDir '$($CacheDir -replace "'", "''")' -DataDir '$($DataDir -replace "'", "''")'$(if ($Borderless) { ' -Borderless' })"

foreach ($k in $Settings.Keys) {
    Set-Item -Path "Env:$k" -Value $Settings[$k]
}

# Ahead-of-time Wave32 shader translation (runs once per cache/build, ~75 s on 9800X3D)
$Rpf   = Join-Path $GameDir "shaders.rpf"
$Mark  = Join-Path $CacheDir "rtx-wave32-shaders-ahead.txt"
$Stamp = "rtx-wave32-v1"
$Have  = if (Test-Path -LiteralPath $Mark) { (Get-Content -LiteralPath $Mark -TotalCount 1).Trim() } else { "" }

if ((-not $NoPrecompile -and $Have -ne $Stamp) -or $PrecompileShaders) {
    if (Test-Path -LiteralPath $Rpf -PathType Leaf) {
        Write-Host "Precompiling 25,600+ native Wave32 shaders into $CacheDir (one-time, ~75 s)..." -ForegroundColor Cyan
        & $Exe shaders $Rpf
        if ($LASTEXITCODE -eq 0) {
            Set-Content -LiteralPath $Mark -Value $Stamp -Encoding utf8
        } else {
            Write-Warning "Shader precompilation exited with code $LASTEXITCODE; continuing with runtime compilation."
        }
    }
}

if ($Warm) {
    Write-Host "Warming D3D12 pipeline library incrementally (Ctrl+C safe, resumes automatically)..." -ForegroundColor Cyan
    & $Exe warm
}
if ($OnlyPrecompile) {
    if ($LaunchMutex) { try { $LaunchMutex.ReleaseMutex() } catch {}; $LaunchMutex.Dispose() }
    exit 0
}

$StampTime = Get-Date -Format "yyyyMMdd-HHmmss"
$LogPath   = Join-Path $LogsDir "victory-4060-rtx-$Preset-$StampTime.log"

Write-Host "=================================================================" -ForegroundColor Cyan
Write-Host "  VICTORY-X RTX 4060 8GB (1920x1080 | DLSS 4 + FG 2x | 16GB Safe)" -ForegroundColor Cyan
Write-Host "=================================================================" -ForegroundColor Cyan
Write-Host "Preset : $Preset - $PresetNote" -ForegroundColor Green
Write-Host "Output : $ResLabel $(if ($Borderless) { '(Borderless Fullscreen)' } else { '(Exact 1920x1080 Window)' }) | Console: $Console"
Write-Host "DLSS   : $(if ($UseDlss) { "$DlssMode (Preset $($DlssPreset.ToUpper())) | Frame Gen: $(if ($UseFrameGen) { '2x ON (focus window to activate)' } else { 'Ready (F1 to enable)' })" } else { 'OFF' })"
Write-Host "Light  : $(if ($UseRT) { 'Native Ray Tracing (BVH + RT Native, non-blocking resolve)' } else { 'Indirect Light + Specular Stand-In (RT off for max FPS)' })"
Write-Host "Memory : 8GB VRAM MipDrop=$MipDrop(min=${MipDropMin}px, BC3<=1024px faces protected) TexRoom=${TexRoomPct}% | 16GB Guard ON"
Write-Host "Speed  : Wave32 | AsyncLand=1 | DynamicWait=1 | WaitResident=0 | Safe Shaders (no broken pieces) | High Priority"
Write-Host "Keys   : F1 = Mouse-Clickable Settings Menu | F2 = Free/Lock Mouse | F3 = Cycle HUD" -ForegroundColor Yellow
Write-Host "Mouse  : Click window to look (Sens=$($MouseSens)%, live in F1) | LMB=RT | RMB=LT | MMB=RS | WASD=Move" -ForegroundColor Yellow
Write-Host "Cache  : $CacheDir | Saves: $DataDir"
Write-Host "Log    : $LogPath"
Write-Host ""

$PriorityJob = Start-Job -ArgumentList $Root -ScriptBlock {
    param($r)
    $deadline = (Get-Date).AddSeconds(60)
    while ((Get-Date) -lt $deadline) {
        $procs = Get-Process -Name "victory" -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$r*" }
        if ($procs) {
            foreach ($p in $procs) { try { $p.PriorityClass = 'High' } catch {} }
            break
        }
        Start-Sleep -Milliseconds 500
    }
}

$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$exitCode = 0
Push-Location $Root
try {
    & $Exe run $GameExe --execute --console $Console 2>&1 |
        ForEach-Object { "$_" } |
        Tee-Object -FilePath $LogPath
    $exitCode = $LASTEXITCODE
} finally {
    Pop-Location
    $ErrorActionPreference = $prevEap
    if ($PriorityJob) {
        Stop-Job -Job $PriorityJob -ErrorAction SilentlyContinue | Out-Null
        Remove-Job -Job $PriorityJob -Force -ErrorAction SilentlyContinue | Out-Null
    }
    if ($LaunchMutex) {
        try { $LaunchMutex.ReleaseMutex() } catch {}
        $LaunchMutex.Dispose()
    }
}
exit $exitCode
