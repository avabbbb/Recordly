//! Low-overhead native cursor telemetry recorder (Win32 `GetCursorPos` + button state).
//! Produces Recordly 2.0-compatible cursor samples for auto-zoom & cursor highlight effects.

use anyhow::Result;
use parking_lot::Mutex;
use recordly_core::project::CursorSample;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub struct CursorTelemetryRecorder {
    stop_flag: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<CursorSample>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CursorTelemetryRecorder {
    pub fn start(origin_x: i32, origin_y: i32, width: u32, height: u32, hz: u32) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::with_capacity(2048)));
        let flag = stop_flag.clone();
        let buf = samples.clone();
        let interval = Duration::from_micros(1_000_000 / hz.clamp(10, 120) as u64);
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;

        let handle = std::thread::spawn(move || {
            let start = Instant::now();
            while !flag.load(Ordering::Relaxed) {
                if let Some((px, py, left, right)) = sample_cursor_os() {
                    let nx = ((px - origin_x) as f32 / w).clamp(0.0, 1.0);
                    let ny = ((py - origin_y) as f32 / h).clamp(0.0, 1.0);
                    let time_ms = start.elapsed().as_millis() as u64;
                    buf.lock().push(CursorSample {
                        time_ms,
                        x: nx,
                        y: ny,
                        left_down: left,
                        right_down: right,
                    });
                }
                std::thread::sleep(interval);
            }
        });

        Self {
            stop_flag,
            samples,
            handle: Some(handle),
        }
    }

    pub fn stop_and_collect(mut self) -> Vec<CursorSample> {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        std::mem::take(&mut *self.samples.lock())
    }

    pub fn save_json(samples: &[CursorSample], path: impl AsRef<Path>) -> Result<()> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_vec(samples)?)?;
        Ok(())
    }
}

#[cfg(windows)]
fn sample_cursor_os() -> Option<(i32, i32, bool, bool)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
        let left = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
        let right = (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0;
        Some((pt.x, pt.y, left, right))
    }
}

#[cfg(not(windows))]
fn sample_cursor_os() -> Option<(i32, i32, bool, bool)> {
    None
}
