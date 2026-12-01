//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);
static SHARED_BUDGET: AtomicU64 = AtomicU64::new(0);
static SHARED_USED: AtomicU64 = AtomicU64::new(0);
static SHARED_PRESSURED: AtomicBool = AtomicBool::new(false);
static SHARED_CRITICAL: AtomicBool = AtomicBool::new(false);
static NEXT_SHARED_SAMPLE: AtomicU64 = AtomicU64::new(0);
static OOM_RECOVERIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
        SHARED_PRESSURED.store(true, Ordering::Relaxed);
        SHARED_CRITICAL.store(true, Ordering::Relaxed);
        PRESSURED.store(true, Ordering::Relaxed);
        OOM_RECOVERIES[1].fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn note_oom_recovered() {
    OOM_RECOVERIES[0].fetch_add(1, Ordering::Relaxed);
}

#[allow(dead_code)]
pub(crate) fn oom_stats() -> [u64; 2] {
    [
        OOM_RECOVERIES[0].load(Ordering::Relaxed),
        OOM_RECOVERIES[1].load(Ordering::Relaxed),
    ]
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit(now: u64) -> u64 {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
    }
    AVAILABLE_COMMIT.load(Ordering::Relaxed)
}

fn store_shared_sample(budget: u64, used: u64) {
    SHARED_BUDGET.store(budget, Ordering::Relaxed);
    SHARED_USED.store(used, Ordering::Relaxed);
    let cap = shared_cap_bytes();
    let effective = effective_shared_budget(budget, cap);
    let was = SHARED_PRESSURED.load(Ordering::Relaxed);
    let sp = next_shared_pressure_for_cap(was, effective, used, very_limited_host_ram(), cap.is_some());
    let sc = is_shared_critical_for_cap(effective, used, very_limited_host_ram(), cap.is_some());
    SHARED_PRESSURED.store(sp, Ordering::Relaxed);
    SHARED_CRITICAL.store(sc, Ordering::Relaxed);
}

fn sample_shared(now: u64) -> Option<(u64, u64)> {
    let next = NEXT_SHARED_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_SHARED_SAMPLE
            .compare_exchange(next, now.saturating_add(100), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some([_, _, budget, used]) = crate::host::host().and_then(|h| h.video_memory())
    {
        store_shared_sample(budget, used);
    }
    let budget = SHARED_BUDGET.load(Ordering::Relaxed);
    (budget > 0).then(|| (budget, SHARED_USED.load(Ordering::Relaxed)))
}

pub(crate) fn shared_memory() -> Option<(u64, u64)> {
    let budget = SHARED_BUDGET.load(Ordering::Relaxed);
    (budget > 0).then(|| (budget, SHARED_USED.load(Ordering::Relaxed)))
}

pub(crate) fn shared_pressured() -> bool {
    SHARED_PRESSURED.load(Ordering::Relaxed)
}

pub(crate) fn shared_critical() -> bool {
    SHARED_CRITICAL.load(Ordering::Relaxed)
}

fn shared_headroom(budget: u64, used: u64) -> Option<u64> {
    (budget > 0).then(|| budget.saturating_sub(used))
}

/// Optional hard ceiling on WDDM `NON_LOCAL` shared GPU memory in bytes
/// (`VICTORY_SHARED_CAP_MB`, unset/0: disabled, uses the full OS budget).
/// On 8 GB VRAM / 16 GB RAM hosts, setting this to 2048 starts trimming at
/// 1,536 MiB (75%) and enters critical eviction at 1,843 MiB (90%) so shared
/// GPU memory stays under 2 GiB instead of climbing to the 7.4 GiB WDDM wall.
pub(crate) fn shared_cap_bytes() -> Option<u64> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    *CAP.get_or_init(|| {
        let mb = std::env::var("VICTORY_SHARED_CAP_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&mb| mb > 0)?;
        tracing::info!(shared_cap_mb = mb, "shared GPU memory cap active (VICTORY_SHARED_CAP_MB)");
        Some(mb << 20)
    })
}

fn effective_shared_budget(budget: u64, cap: Option<u64>) -> u64 {
    match cap {
        Some(c) if c > 0 => if budget > 0 { budget.min(c) } else { c },
        _ => budget,
    }
}

/// True when `VICTORY_SHARED_CAP_MB` is active and current shared GPU usage
/// has reached or exceeded the configured cap.
pub(crate) fn shared_over_cap() -> bool {
    let Some(cap) = shared_cap_bytes() else {
        return false;
    };
    let used = SHARED_USED.load(Ordering::Relaxed);
    used >= cap
}

/// Shared-GPU-memory pressure percentages `(enter, clear, critical)` for the
/// Windows WDDM `NON_LOCAL` budget (50% of physical RAM, ~7.4 GB on 16 GB PCs).
/// Without `VICTORY_SHARED_CAP_MB`, pressure engages above 78% and clears at
/// 70% (critical at 86%/88%). With `VICTORY_SHARED_CAP_MB`, tighter margins
/// (75% / 55% / 90% of the cap) keep usage under the cap.
fn shared_thresholds_for(very_limited: bool, capped: bool) -> (u64, u64, u64) {
    if capped {
        (75, 55, 90)
    } else if very_limited {
        (78, 70, 86)
    } else {
        (78, 70, 88)
    }
}

fn next_shared_pressure_for_cap(was: bool, budget: u64, used: u64, very_limited: bool, capped: bool) -> bool {
    if budget == 0 {
        return false;
    }
    let (enter, clear, _) = shared_thresholds_for(very_limited, capped);
    let pct = if was { clear } else { enter };
    u128::from(used) * 100 >= u128::from(budget) * u128::from(pct)
}

#[cfg(test)]
fn next_shared_pressure_for(was: bool, budget: u64, used: u64, very_limited: bool) -> bool {
    next_shared_pressure_for_cap(was, budget, used, very_limited, false)
}

fn is_shared_critical_for_cap(budget: u64, used: u64, very_limited: bool, capped: bool) -> bool {
    let (_, _, crit) = shared_thresholds_for(very_limited, capped);
    budget > 0 && u128::from(used) * 100 >= u128::from(budget) * u128::from(crit)
}

#[cfg(test)]
fn is_shared_critical_for(budget: u64, used: u64, very_limited: bool) -> bool {
    is_shared_critical_for_cap(budget, used, very_limited, false)
}

fn shared_trim_target_for_cap(budget: u64, used: u64, very_limited: bool, capped: bool) -> u64 {
    let (enter, clear, _) = shared_thresholds_for(very_limited, capped);
    if budget == 0 || u128::from(used) * 100 < u128::from(budget) * u128::from(enter) {
        return 0;
    }
    let low = (u128::from(budget) * u128::from(clear) / 100) as u64;
    used.saturating_sub(low)
}

#[cfg(test)]
fn shared_trim_target_for(budget: u64, used: u64, very_limited: bool) -> u64 {
    shared_trim_target_for_cap(budget, used, very_limited, false)
}

/// How many bytes of NON_LOCAL shared-GPU-memory caches should be evicted to
/// bring usage back down to the clear watermark (0 when healthy).
pub(crate) fn shared_trim_bytes() -> u64 {
    let Some((budget, used)) = shared_memory() else {
        return 0;
    };
    let cap = shared_cap_bytes();
    let effective = effective_shared_budget(budget, cap);
    shared_trim_target_for_cap(effective, used, very_limited_host_ram(), cap.is_some())
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

fn has_shared_upload_reserve_for(shared: Option<(u64, u64)>, bake: bool, very_limited: bool) -> bool {
    let Some((budget, used)) = shared else {
        return true;
    };
    let Some(free) = shared_headroom(budget, used) else {
        return true;
    };
    let min = match (very_limited, bake) {
        (true, true) => 256 * MIB,
        (true, false) => 640 * MIB,
        (false, true) => 256 * MIB,
        (false, false) => 768 * MIB,
    };
    free >= min
}

fn has_shared_upload_reserve(shared: Option<(u64, u64)>, bake: bool) -> bool {
    if let (Some(cap), Some((budget, used))) = (shared_cap_bytes(), shared) {
        let effective = effective_shared_budget(budget, Some(cap));
        let free = effective.saturating_sub(used);
        let min = if bake { 128 * MIB } else { 384 * MIB };
        return free >= min;
    }
    has_shared_upload_reserve_for(shared, bake, very_limited_host_ram())
}

fn has_shared_growth_reserve_for(shared: Option<(u64, u64)>, bake: bool, very_limited: bool) -> bool {
    let Some((budget, used)) = shared else {
        return true;
    };
    let Some(free) = shared_headroom(budget, used) else {
        return true;
    };
    let min = match (very_limited, bake) {
        (true, true) => 512 * MIB,
        (true, false) => 1024 * MIB,
        (false, true) => 512 * MIB,
        (false, false) => 1280 * MIB,
    };
    free >= min
}

fn has_shared_growth_reserve(shared: Option<(u64, u64)>, bake: bool) -> bool {
    if let (Some(cap), Some((budget, used))) = (shared_cap_bytes(), shared) {
        let effective = effective_shared_budget(budget, Some(cap));
        let free = effective.saturating_sub(used);
        let min = if bake { 256 * MIB } else { 512 * MIB };
        return free >= min;
    }
    has_shared_growth_reserve_for(shared, bake, very_limited_host_ram())
}

/// Leave commit and WDDM NON_LOCAL shared GPU memory for game allocations and
/// submissions already in flight while still letting bindless textures and
/// one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_upload_reserve(sample_commit(now), bake) && has_shared_upload_reserve(sample_shared(now), bake)
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    // With `VICTORY_STAGE_HELD` (`crate::pool::stage_held`), no new block of
    // upload memory is committed while shared GPU memory is above its clear
    // watermark, not only above the 78 % that raises `shared_pressured`. The
    // free ranges of blocks already made are still handed out: the switch
    // stops the pool growing, it never refuses a texture its upload.
    if crate::pool::stage_held() > 0 && shared_trim_bytes() > 0 {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake) && has_shared_growth_reserve(sample_shared(now), bake)
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
}

/// True on 16 GB RAM hosts (`<= 20 GiB` physical RAM) where pagefile
/// thrashing and the 50% WDDM NON_LOCAL cap (~7.4 GB) hit much earlier.
pub(crate) fn very_limited_host_ram() -> bool {
    static VERY_LIMITED: OnceLock<bool> = OnceLock::new();
    *VERY_LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 20 * GIB))
}

fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    if was {
        physical < 5 * GIB || commit < 6 * GIB
    } else {
        physical <= 3 * GIB || commit <= 4 * GIB
    }
}

/// Called by the periodic submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let (physical, commit) = (status.ullAvailPhys, status.ullAvailPageFile);
    let memory = crate::host::host().and_then(|h| h.video_memory());
    let shared = memory.map(|[_, _, sb, su]| {
        store_shared_sample(sb, su);
        (sb, su)
    });
    let shared_free = shared.and_then(|(sb, su)| shared_headroom(sb, su));
    let mut headroom = physical.min(commit);
    if let Some(sf) = shared_free {
        headroom = headroom.min(sf);
    }
    HEADROOM.store(headroom, Ordering::Relaxed);
    let was = pressured();
    let ram_pressure = next_pressure(was && !shared_pressured(), physical, commit);
    let sp = shared_pressured();
    let pressure = ram_pressure || sp;
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        let (sb_mib, su_mib) = shared.map_or((0, 0), |(sb, su)| (sb >> 20, su >> 20));
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                shared_used_mib = su_mib,
                shared_budget_mib = sb_mib,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host/shared GPU memory pressure: limiting texture prefetch and trimming upload/window storage"
            );
        } else {
            tracing::info!(
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                shared_used_mib = su_mib,
                shared_budget_mib = sb_mib,
                "host/shared GPU memory pressure cleared"
            );
        }
    }
    #[cfg(windows)]
    if breakdown() {
        log_breakdown(memory);
    }
}

/// `VICTORY_MEMORY_BREAKDOWN=1`: one line a second, naming what holds shared
/// GPU memory. Off unless set. Run 2026-11-30 (porch and indoor) had shared
/// memory at 4.8-5.7 GB while the pool's staging was let go aggressively, so
/// the log had to say whose bytes they were.
///
/// The system's `NON_LOCAL` count is what the card could not keep, not what
/// was allocated for it: a texture, target or buffer of ours that VRAM
/// pushed into the PC's memory is still one of ours, but which card
/// allocation the driver paged out is not told to us. This line counts what
/// the crate can: the staging buffers of title textures (each one holds
/// title bytes for the card), the empty blocks both pools keep, the tiles
/// given to levels on demand, the host copies alive, the title's own page
/// pool (the 64 KiB pages it registers for its tiled resources), and the
/// write-back buffers the card fills and the title's processor reads, with
/// how many of those are alive in lists now (the made figure counts what was
/// ever made) and how many the upload pool keeps. The
/// rest is the title's own memory and the driver's; a diagnostics build
/// (`-Diag`) prints the full account and the address-space walk.
#[cfg(windows)]
fn breakdown() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_BREAKDOWN").is_some_and(|v| v == "1"))
}

/// Logs [`breakdown`]'s line, at most once a second (the sweep can call
/// [`refresh`] more often): read-only counters, no lock held across the log.
#[cfg(windows)]
fn log_breakdown(memory: Option<[u64; 4]>) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::coarse_ms();
    if now.saturating_sub(LAST.load(Ordering::Relaxed)) < 1000 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    let [own_budget, own_used, shared_budget, shared_used] = memory.unwrap_or([0; 4]);
    let [texture_blocks, staging_blocks] = crate::pool::memory();
    let [filled, filled_bytes] = [0, 1].map(|i| crate::resource::KINDS[i].load(Ordering::Relaxed));
    let [hosts, host_bytes] = [0, 1].map(|i| crate::resource::HOST_TEXTURES[i].load(Ordering::Relaxed));
    let [shared_made, shared_made_bytes] = [2, 3].map(|i| crate::host::MADE[i].load(Ordering::Relaxed));
    // Not a `MADE` count: buffers alive in lists right now (the made figure
    // runs ahead of it by what was let go) and what the upload pool keeps.
    let [alive_uploads, alive_upload_bytes] = [6, 7].map(|i| crate::host::ALIVE[i].load(Ordering::Relaxed));
    let (pooled, pooled_bytes) = crate::host::upload_pool_bytes();
    let (page_pool, page_pools) = crate::resource::page_pool_bytes();
    let tiled = crate::tiles::STATS[0].load(Ordering::Relaxed);
    let mib = |bytes: u64| bytes >> 20;
    tracing::info!(
        "memory breakdown, frame {} (VICTORY_MEMORY_BREAKDOWN=1): shared GPU memory {} of {} MB in use, \
         the card's own {} of {} MB; staging of title textures {} MB alive; blocks kept {} MB of textures, \
         {} MB of staging buffers (VICTORY_STAGE_HELD={}); levels on demand: {} tiled textures \
         hold {} MB of tiles; host copies of textures the title fills {} alive {} MB; host textures {} alive \
          {} MB; the title's page pool {} MB in {} pools; shared buffers (the card writes, the title's \
          processor reads) made since the start {} of {} MB, {} of them ({} MB) alive in lists now; the \
          upload pool (VICTORY_UPLOAD_POOL) keeps {} ({} MB); shadow mirrors alive (VICTORY_SHADOW_SHARED_MB) \
          {} of {} MB",

        crate::frame::current(),
        mib(shared_used),
        mib(shared_budget),
        mib(own_used),
        mib(own_budget),
        mib(crate::texture::live_staging_bytes()),
        texture_blocks,
        staging_blocks,
        crate::pool::stage_held(),
        tiled,
        mib(crate::tiles::given_total()),
        filled,
        mib(filled_bytes),
        hosts,
        mib(host_bytes),
        mib(page_pool),
        page_pools,
        shared_made,
        mib(shared_made_bytes),
        alive_uploads,
        mib(alive_upload_bytes),
         pooled,
         mib(pooled_bytes),
         mib(crate::shadow::shadow_shared_live()),
         mib(crate::shadow::shadow_shared_most()),
     );
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

/// True when OS commit headroom is critically low (< 1.5 GiB), WDDM NON_LOCAL
/// shared GPU memory is >= 84% of budget, or an allocation just failed with
/// `E_OUTOFMEMORY`, requiring emergency throttling.
pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    let _ = sample_shared(now);
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
        || sample_commit(now) < 1536 * MIB
        || shared_critical()
}

/// (Fox port C) Which host-RAM caps the texture pass picked by index takes
/// (`VICTORY_TEXTURE_RAM_CAPS`, default 1 = cool_fox's behaviour, all
/// caps; A/B candidate): 0 only the critical clause
/// (commit under 1.5 GiB or an out-of-memory return in the last 500 ms:
/// 16 MiB a frame); 1 also the soft ones of cool_fox (64 MiB a frame under
/// pressure or on a <= 32 GiB PC with >= 1 GiB of staging alive, and the
/// 128 MiB base on a <= 32 GiB PC, as in cool_fox). On our PC (32 GB, run-100) pressure
/// was on for most of the run from 2.9 GB free physical memory alone, and
/// the soft caps cut the pass to a third of ours (192 MiB): textures came
/// later ("due" 58,726 against 29,900). The critical clause alone still
/// guards against aborts.
pub(crate) fn soft_caps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_TEXTURE_RAM_CAPS").is_none_or(|v| v != "0");
        tracing::info!(
            "texture pass picked by index under host-RAM pressure: {} (VICTORY_TEXTURE_RAM_CAPS={})",
            if on { "soft caps of 64 / 128 MiB a frame and the critical 16 MiB" } else { "only the critical 16 MiB cap (commit < 1.5 GiB or out of memory)" },
            u8::from(on)
        );
        on
    })
}

/// Frames whose texture pass a host-RAM cap made smaller, since the start:
/// by the critical clause, by the soft ones.
pub(crate) static CAPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`prefetch_limit`] as the pass takes it ([`soft_caps`]), counted.
pub(crate) fn texture_pass_limit(bytes: u64) -> u64 {
    let critical = critical_commit();
    let soft = soft_caps();
    let staging = crate::texture::live_staging_bytes();
    let mut limit = prefetch_limit(bytes, soft && pressured(), critical, soft && limited_host_ram(), staging);
    // On 16 GB RAM hosts, throttle speculative bindless prefetch sooner
    // once staging crosses 512 MiB so working set never spills to the SSD pagefile.
    if soft && !critical && very_limited_host_ram() && staging >= 512 * MIB {
        limit = limit.min(32 << 20);
    }
    if limit < bytes {
        CAPPED[usize::from(!critical)].fetch_add(1, Ordering::Relaxed);
    }
    limit
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }

    #[test]
    fn shared_gpu_memory_pressure_hysteresis_and_trim_guard_16gb_wddm_cap() {
        let budget = 7375 * MIB; // 16 GB host WDDM NON_LOCAL cap
        // 16 GB host thresholds: 78% enter (~5752 MB) / 70% clear (~5162 MB) / 86% critical (~6342 MB)
        assert!(!next_shared_pressure_for(false, budget, 5500 * MIB, true)); // normal gameplay: NOT pressured!
        assert!(next_shared_pressure_for(false, budget, 5800 * MIB, true));  // >= 78% enters pressure
        assert!(next_shared_pressure_for(true, budget, 5300 * MIB, true));   // stays pressured until < 70%
        assert!(!next_shared_pressure_for(true, budget, 5100 * MIB, true));  // < 70% clears
        assert!(!is_shared_critical_for(budget, 6200 * MIB, true));
        assert!(is_shared_critical_for(budget, 6400 * MIB, true));           // >= 86% critical
        assert_eq!(shared_trim_target_for(budget, 5500 * MIB, true), 0);
        assert!(shared_trim_target_for(budget, 6400 * MIB, true) >= 1200 * MIB);
        assert!(has_shared_growth_reserve_for(Some((budget, 6000 * MIB)), false, true));
        assert!(!has_shared_growth_reserve_for(Some((budget, 6400 * MIB)), false, true));
        assert!(has_shared_upload_reserve_for(Some((budget, 6600 * MIB)), true, true));
        assert!(!has_shared_upload_reserve_for(Some((budget, 6800 * MIB)), false, true));

        // >20 GB host thresholds: 78% enter / 70% clear / 88% critical
        assert!(!next_shared_pressure_for(false, budget, 5500 * MIB, false));
        assert!(next_shared_pressure_for(false, budget, 5800 * MIB, false));
        assert!(!is_shared_critical_for(budget, 6400 * MIB, false));
        assert!(is_shared_critical_for(budget, 6550 * MIB, false));

        // Explicit 2 GiB shared cap: 75% enter (1536 MiB) / 55% clear (1126 MiB) / 90% critical (1843 MiB)
        let cap = effective_shared_budget(budget, Some(2048 * MIB));
        assert_eq!(cap, 2048 * MIB);
        assert!(!next_shared_pressure_for_cap(false, cap, 1500 * MIB, true, true));
        assert!(next_shared_pressure_for_cap(false, cap, 1550 * MIB, true, true));
        assert!(next_shared_pressure_for_cap(true, cap, 1200 * MIB, true, true));
        assert!(!next_shared_pressure_for_cap(true, cap, 1100 * MIB, true, true));
        assert!(!is_shared_critical_for_cap(cap, 1800 * MIB, true, true));
        assert!(is_shared_critical_for_cap(cap, 1850 * MIB, true, true));
        assert!(shared_trim_target_for_cap(cap, 1850 * MIB, true, true) >= 700 * MIB);
    }
}
