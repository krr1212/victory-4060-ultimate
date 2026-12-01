//! Periodic process heap trim (`VICTORY_HEAP_TRIM_S`, seconds; unset or `0`: off).
//!
//! Rust's `System` allocator uses the Windows process heap (`HeapAlloc`), which
//! keeps freed segments committed until trimmed. On 16 GB PCs those idle
//! committed segments compete with the title and shared GPU memory. Calling
//! `HeapOptimizeResources` on a dedicated low-frequency background thread
//! decommits free segments and stops automatically if two trims ever exceed
//! 30 ms.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Since start: trims completed, working-set bytes reclaimed, longest trim (us).
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn every_s() -> u64 {
    std::env::var("VICTORY_HEAP_TRIM_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Process working set and private commit bytes.
fn memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain POD struct filled in by `K32GetProcessMemoryInfo`.
    let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: pseudo-handle for current process and sized counters buffer.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(),
            c.cb,
        )
    } != 0;
    if ok {
        (c.WorkingSetSize as u64, c.PrivateUsage as u64)
    } else {
        (0, 0)
    }
}

/// Runs one `HeapOptimizeResources` pass and returns its duration in microseconds.
fn trim() -> u64 {
    use windows_sys::Win32::System::Memory::{
        GetProcessHeap, HeapOptimizeResources, HeapSetInformation,
    };
    #[repr(C)]
    struct Optimize {
        version: u32,
        flags: u32,
    }
    const _: () = assert!(size_of::<Optimize>() == 8);
    let info = Optimize {
        version: 1,
        flags: 0,
    };
    let began = std::time::Instant::now();
    // SAFETY: current process heap and valid `HEAP_OPTIMIZE_RESOURCES_INFORMATION` struct.
    unsafe {
        HeapSetInformation(
            GetProcessHeap(),
            HeapOptimizeResources,
            (&raw const info).cast(),
            size_of::<Optimize>(),
        );
    }
    began.elapsed().as_micros() as u64
}

/// Starts the background heap-trim thread once (called when the host device is ready).
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let every = every_s();
        if every == 0 {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("victory-heapcare".into())
            .spawn(move || {
                let mut slow = 0u32;
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(every));
                    let (ws, private) = memory();
                    let us = trim();
                    let (ws_after, private_after) = memory();
                    let n = STATS[0].fetch_add(1, Relaxed) + 1;
                    let back = ws.saturating_sub(ws_after);
                    STATS[1].fetch_add(back, Relaxed);
                    STATS[2].fetch_max(us, Relaxed);
                    if n <= 3 || n.is_multiple_of(6) {
                        tracing::info!(
                            "process heap trimmed (VICTORY_HEAP_TRIM_S={every}): {:.1} ms; working set {} -> {} MB, \
                             private {} -> {} MB; {} trims gave back {} MB, longest {:.1} ms",
                            us as f64 / 1e3,
                            ws >> 20,
                            ws_after >> 20,
                            private >> 20,
                            private_after >> 20,
                            n,
                            STATS[1].load(Relaxed) >> 20,
                            STATS[2].load(Relaxed) as f64 / 1e3
                        );
                    }
                    // The process heap lock is held during a trim: back off permanently
                    // if two trims ever take longer than 30 ms.
                    if us > 30_000 {
                        slow += 1;
                        if slow >= 2 {
                            tracing::warn!("process heap trim exceeded 30 ms twice: disabling further trims");
                            return;
                        }
                    }
                }
            });
    });
}
