//! Native OS process memory (RSS / WorkingSet / PrivateBytes) and high-resolution perf timers.

use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySnapshot {
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub private_bytes: u64,
    pub working_set_mb: f64,
    pub peak_working_set_mb: f64,
    pub private_mb: f64,
}

impl MemorySnapshot {
    pub fn from_bytes(working_set: u64, peak_working_set: u64, private: u64) -> Self {
        const MIB: f64 = 1024.0 * 1024.0;
        Self {
            working_set_bytes: working_set,
            peak_working_set_bytes: peak_working_set,
            private_bytes: private,
            working_set_mb: (working_set as f64) / MIB,
            peak_working_set_mb: (peak_working_set as f64) / MIB,
            private_mb: (private as f64) / MIB,
        }
    }
}

/// Samples real OS process memory directly via Win32 `K32GetProcessMemoryInfo` (zero subprocess spawn).
#[cfg(windows)]
pub fn sample_process_memory() -> MemorySnapshot {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        );
        if ok != 0 {
            return MemorySnapshot::from_bytes(
                counters.WorkingSetSize as u64,
                counters.PeakWorkingSetSize as u64,
                counters.PrivateUsage as u64,
            );
        }
    }
    MemorySnapshot::from_bytes(0, 0, 0)
}

#[cfg(not(windows))]
pub fn sample_process_memory() -> MemorySnapshot {
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            let mut parts = statm.split_whitespace();
            let _size = parts.next();
            if let Some(rss_pages) = parts.next().and_then(|s| s.parse::<u64>().ok()) {
                let bytes = rss_pages * 4096;
                return MemorySnapshot::from_bytes(bytes, bytes, bytes);
            }
        }
    }
    MemorySnapshot::from_bytes(0, 0, 0)
}

pub struct PerfTimer {
    start: Instant,
}

impl PerfTimer {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub fn elapsed_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1_000.0
    }

    pub fn elapsed_us(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_nonzero_working_set_on_windows() {
        let mem = sample_process_memory();
        #[cfg(windows)]
        assert!(mem.working_set_bytes > 0);
        assert!(mem.working_set_mb >= 0.0);
    }
}
