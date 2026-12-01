//! `recordly-snip` — Complete Snipaste-grade screenshot, auto-window/UI-element detection,
//! pixel magnifier color picker, scrolling long-screenshot stitcher, full editable annotation
//! vector engine, capture history, and native Win32 always-on-top desktop pin suite.

pub mod annotations;
pub mod capture;
pub mod color_picker;
pub mod history;
pub mod pin;
pub mod scroll_capture;

pub use annotations::{AnnotationCanvas, AnnotationItem, AnnotationShape, ColorRgba};
pub use capture::{
    DetectedWindow, DisplayInfo, ScreenRect, capture_display, capture_full_desktop,
    capture_screen_rect, create_synthetic_frame, detect_windows, enumerate_displays,
    hit_test_window_or_element, virtual_desktop_bounds,
};
pub use color_picker::{
    MagnifierPatch, PickedColor, extract_magnifier_patch, format_color, pick_color_at_screen,
    pick_color_from_image,
};
pub use history::{SnipHistory, SnipHistoryEntry, SnipHistoryMeta};
pub use pin::{DesktopPin, DesktopPinMeta, PinManager, PinTransform, run_native_pin_window};
pub use scroll_capture::{
    FrameStitchStep, ScrollStitchConfig, ScrollStitchReport, stitch_vertical_scroll,
};
