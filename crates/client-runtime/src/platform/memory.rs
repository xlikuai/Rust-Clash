//! Configure the desktop backend allocator and release unused pages after UI work.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn has_malloc_policy(legacy: bool, tunables: &str) -> bool {
    legacy
        || tunables
            .split(':')
            .filter_map(|entry| entry.split_once('='))
            .any(|(key, _)| {
                matches!(
                    key,
                    "glibc.malloc.mmap_threshold"
                        | "glibc.malloc.trim_threshold"
                        | "glibc.malloc.mmap_max"
                        | "glibc.malloc.top_pad"
                )
            })
}

/// Configure the owner's allocator before GUI libraries or the async runtime start.
///
/// # Safety
/// Must run at single-threaded process startup, before libraries or background
/// workers can allocate concurrently. Do not call from another thread or a signal handler.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub unsafe fn initialize_owner_allocator() {
    let legacy = [
        "MALLOC_MMAP_THRESHOLD_",
        "MALLOC_TRIM_THRESHOLD_",
        "MALLOC_MMAP_MAX_",
        "MALLOC_TOP_PAD_",
    ]
    .into_iter()
    .any(|key| std::env::var_os(key).is_some());
    let tunables = std::env::var_os("GLIBC_TUNABLES").unwrap_or_default();
    if !has_malloc_policy(legacy, &tunables.to_string_lossy()) {
        // SAFETY: the owner calls this before starting threads. The threshold
        // is a valid c_int in bytes and mallopt does not borrow program memory.
        let _ = unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024) };
    }
}

/// Best-effort reclamation of free pages; live allocations and subsequent allocations remain valid.
///
/// Throttled: callers fire on page changes, focus loss and occlusion, and
/// trimming the working set evicts live renderer pages too. Repeating it
/// every few seconds makes the next repaint fault everything back in,
/// which shows up as a CPU spike. Once per interval is plenty.
pub fn release_unused_heap() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) {
            return;
        }
        *last = Some(Instant::now());
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: glibc's thread-safe trim only releases completely free pages.
    unsafe {
        libc::malloc_trim(0);
    }

    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: NULL examines all zones; zero requests maximal release of
        // unused pages. libSystem supplies this API on macOS 10.7 and later.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::{
            Memory::{HeapOptimizeResources, HeapSetInformation},
            SystemServices::{
                HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
            },
            Threading::GetCurrentProcess,
        };
        let information = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
            Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
            Flags: 0,
        };
        // SAFETY: a NULL handle optimizes all LFH caches. The SDK structure is
        // initialized and remains alive for this synchronous call. Failure is
        // harmless; heaps without releasable resources can remain unchanged.
        unsafe {
            HeapSetInformation(
                std::ptr::null_mut(),
                HeapOptimizeResources,
                (&information as *const HEAP_OPTIMIZE_RESOURCES_INFORMATION).cast(),
                std::mem::size_of_val(&information),
            );
            // Heap optimization alone leaves freed pages resident, so the
            // working set (what Task Manager shows) stays at its high-water
            // mark after heavy pages. Trimming returns those pages; live
            // pages fault back in on demand. Declared directly because the
            // windows-sys binding sits behind an extra feature.
            unsafe extern "system" {
                fn SetProcessWorkingSetSize(
                    process: *mut std::ffi::c_void,
                    minimum: usize,
                    maximum: usize,
                ) -> i32;
                fn K32GetProcessMemoryInfo(
                    process: *mut std::ffi::c_void,
                    counters: *mut ProcessMemoryCounters,
                    size: u32,
                ) -> i32;
            }
            #[repr(C)]
            struct ProcessMemoryCounters {
                cb: u32,
                page_fault_count: u32,
                peak_working_set_size: usize,
                working_set_size: usize,
                quota_peak_paged_pool_usage: usize,
                quota_paged_pool_usage: usize,
                quota_peak_non_paged_pool_usage: usize,
                quota_non_paged_pool_usage: usize,
                pagefile_usage: usize,
                peak_pagefile_usage: usize,
            }
            // Only trim when the working set is actually bloated. The
            // proxies page legitimately sits near 100MB with glyph and
            // node-card pages; trimming there evicted live pages that the
            // next repaint faulted back in, making steady CPU worse than
            // upstream (which never trims and sits at several hundred MB).
            // But never trimming while focused let the heap high-water
            // mark sit at 376MB on the proxies page (settings ~134MB,
            // idle ~59MB, hardware acceleration on). 160MB is the
            // balance: ordinary pages never trim, and the UI's 15s
            // periodic check pulls a bloated peak back toward the live
            // set within seconds, so the fault-back cost stays amortized
            // instead of spiking every repaint.
            let mut counters = ProcessMemoryCounters {
                cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
                page_fault_count: 0,
                peak_working_set_size: 0,
                working_set_size: 0,
                quota_peak_paged_pool_usage: 0,
                quota_paged_pool_usage: 0,
                quota_peak_non_paged_pool_usage: 0,
                quota_non_paged_pool_usage: 0,
                pagefile_usage: 0,
                peak_pagefile_usage: 0,
            };
            let measured = K32GetProcessMemoryInfo(
                GetCurrentProcess().cast(),
                &mut counters,
                counters.cb,
            ) != 0;
            if !measured || counters.working_set_size > 160 * 1024 * 1024 {
                SetProcessWorkingSetSize(
                    GetCurrentProcess().cast(),
                    usize::MAX,
                    usize::MAX,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn preserves_explicit_large_allocation_policies() {
        assert!(has_malloc_policy(true, ""));
        for entry in [
            "glibc.malloc.mmap_threshold=262144",
            "glibc.malloc.trim_threshold=1048576",
            "glibc.malloc.mmap_max=0",
            "glibc.malloc.top_pad=65536",
        ] {
            assert!(has_malloc_policy(
                false,
                &format!("glibc.malloc.arena_max=2:{entry}")
            ));
        }
        assert!(!has_malloc_policy(false, ""));
        assert!(!has_malloc_policy(false, "glibc.malloc.arena_max=2"));
    }

    #[test]
    fn reclaim_keeps_live_allocations_valid_and_allows_further_allocation() {
        let live: Vec<Vec<u8>> = (0..16).map(|n| vec![n; 65536]).collect();
        let temporary: Vec<Vec<u8>> = (0..64).map(|n| vec![n; 32768]).collect();
        drop(temporary);
        release_unused_heap();
        for (n, bytes) in live.iter().enumerate() {
            assert!(bytes.iter().all(|&byte| byte == n as u8));
        }
        let next = vec![0xa5; 131072];
        release_unused_heap();
        assert!(next.iter().all(|&byte| byte == 0xa5));
        assert_eq!(live[15][32768], 15);
    }
}
