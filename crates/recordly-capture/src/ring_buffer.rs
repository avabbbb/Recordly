//! Strict byte-bounded capture frame ring buffer enforcing the user's configured RAM cap (MB).

use bytes::Bytes;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub data: Bytes,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RingBufferStats {
    pub current_frames: usize,
    pub current_bytes: usize,
    pub peak_bytes: usize,
    pub max_bytes: usize,
    pub pushed_frames: u64,
    pub popped_frames: u64,
    pub dropped_frames: u64,
}

struct Inner {
    queue: VecDeque<CapturedFrame>,
    current_bytes: usize,
    peak_bytes: usize,
    max_bytes: usize,
    pushed_frames: u64,
    popped_frames: u64,
    dropped_frames: u64,
}

/// Bounded ring buffer that NEVER exceeds `max_bytes`.
/// When backpressure occurs, oldest frames are cleanly evicted and counted instead of leaking RAM.
pub struct MemoryBoundedFrameRing {
    inner: Mutex<Inner>,
}

impl MemoryBoundedFrameRing {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                current_bytes: 0,
                peak_bytes: 0,
                max_bytes: max_bytes.max(1024),
                pushed_frames: 0,
                popped_frames: 0,
                dropped_frames: 0,
            }),
        }
    }

    pub fn push(&self, frame: CapturedFrame) -> bool {
        let frame_len = frame.data.len();
        let mut g = self.inner.lock();
        if frame_len > g.max_bytes {
            g.dropped_frames += 1;
            return false;
        }
        while g.current_bytes + frame_len > g.max_bytes {
            let Some(oldest) = g.queue.pop_front() else {
                break;
            };
            g.current_bytes = g.current_bytes.saturating_sub(oldest.data.len());
            g.dropped_frames += 1;
        }
        g.current_bytes += frame_len;
        if g.current_bytes > g.peak_bytes {
            g.peak_bytes = g.current_bytes;
        }
        g.pushed_frames += 1;
        g.queue.push_back(frame);
        true
    }

    pub fn pop(&self) -> Option<CapturedFrame> {
        let mut g = self.inner.lock();
        let frame = g.queue.pop_front()?;
        g.current_bytes = g.current_bytes.saturating_sub(frame.data.len());
        g.popped_frames += 1;
        Some(frame)
    }

    pub fn stats(&self) -> RingBufferStats {
        let g = self.inner.lock();
        RingBufferStats {
            current_frames: g.queue.len(),
            current_bytes: g.current_bytes,
            peak_bytes: g.peak_bytes,
            max_bytes: g.max_bytes,
            pushed_frames: g.pushed_frames,
            popped_frames: g.popped_frames,
            dropped_frames: g.dropped_frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_strictly_caps_memory_under_burst() {
        let ring = MemoryBoundedFrameRing::new(100_000);
        for i in 0..10u64 {
            ring.push(CapturedFrame {
                timestamp_ms: i * 16,
                width: 100,
                height: 100,
                data: Bytes::from(vec![0u8; 40_000]),
            });
        }
        let st = ring.stats();
        assert!(st.peak_bytes <= 100_000);
        assert_eq!(st.current_frames, 2);
        assert_eq!(st.dropped_frames, 8);
    }
}
