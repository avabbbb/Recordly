//! Edit-proxy media configuration tiers (ultra-fast scrubbing, minimal RAM footprint).

use recordly_core::specs::HardwareAccelPreference;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyQualityPreset {
    /// 360p ~1 Mbps — ultra-tiny, instant scrub on low-end CPUs or huge multi-cam projects
    UltraLight360p,
    /// 540p ~2.2 Mbps — CapCut / DaVinci mobile-grade crisp edit proxy
    FastEdit540p,
    /// 720p ~3.8 Mbps — balanced sharp edit proxy (default)
    Balanced720p,
    /// 1080p ~7 Mbps — high-detail proxy for 4K/8K originals
    Sharp1080p,
}

impl ProxyQualityPreset {
    pub fn max_height(self) -> u32 {
        match self {
            Self::UltraLight360p => 360,
            Self::FastEdit540p => 540,
            Self::Balanced720p => 720,
            Self::Sharp1080p => 1080,
        }
    }

    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::UltraLight360p => 1_000,
            Self::FastEdit540p => 2_200,
            Self::Balanced720p => 3_800,
            Self::Sharp1080p => 7_000,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::UltraLight360p => "360p",
            Self::FastEdit540p => "540p",
            Self::Balanced720p => "720p",
            Self::Sharp1080p => "1080p",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyCodec {
    /// H.264 short-GOP (zero B-frames) — smallest disk footprint, hardware-decodable everywhere
    H264Fast,
    /// All-Intra MJPEG — frame-accurate reverse scrubbing with zero inter-frame decode dependency
    MjpegIntra,
    /// Apple ProRes 422 Proxy (MOV) — industry-standard NLE all-intra proxy
    ProResProxy,
}

impl ProxyCodec {
    pub fn container_ext(self) -> &'static str {
        match self {
            Self::H264Fast => "mp4",
            Self::MjpegIntra | Self::ProResProxy => "mov",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyOptions {
    pub quality: ProxyQualityPreset,
    pub codec: ProxyCodec,
    /// When true, sets GOP = 1 (every frame is a keyframe -> instant reverse & random scrub!).
    /// When false, sets short GOP = 15 with 0 B-frames (smaller files, still near-instant seek).
    pub all_intra: bool,
    pub hardware_accel: HardwareAccelPreference,
    pub generate_waveform: bool,
    pub generate_filmstrip_count: u32,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            quality: ProxyQualityPreset::FastEdit540p,
            codec: ProxyCodec::H264Fast,
            all_intra: false,
            hardware_accel: HardwareAccelPreference::Auto,
            generate_waveform: true,
            generate_filmstrip_count: 8,
        }
    }
}
