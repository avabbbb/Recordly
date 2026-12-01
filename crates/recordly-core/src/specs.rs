//! Full CapCut / 剪映 (latest version) aligned recording and export specifications.
//!
//! Covers every CapCut / 剪映 export & capture parameter:
//! - Resolutions: 480p, 720p, 1080p, 2K (1440p), 4K (2160p), Original, Custom
//! - Aspect ratios: Original, 16:9, 9:16 (抖音/Reels/Shorts), 1:1, 4:3, 3:4 (小红书), 21:9, Custom
//! - Frame rates: 24, 25, 30, 50, 60, Custom
//! - Video codecs: H.264, HEVC (H.265), AV1, ProRes 422, ProRes Proxy, MJPEG
//! - Color spaces: SDR Rec.709, HDR10 PQ (BT.2020 10-bit), HDR HLG (BT.2020 10-bit)
//! - Bitrate tiers: 更低 (Lower), 推荐 (Recommended), 更高 (Higher), Custom kbps, Target MB/min
//! - Rate control: VBR, CBR, CRF/CQP
//! - Audio specs: AAC, PCM, Opus, FLAC at 44.1kHz / 48kHz, 128–320 kbps
//! - Containers: MP4, MOV, MKV, GIF
//! - Hardware acceleration: Auto, NVENC, QSV, AMF, VideoToolbox, Software

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionPreset {
    P480,
    P720,
    P1080,
    Qhd2K,
    Uhd4K,
    Source,
    Custom { width: u32, height: u32 },
}

impl ResolutionPreset {
    /// Returns the short-side target pixels for standard presets (matching CapCut's resolution logic,
    /// where 1080p vertical 9:16 is 1080x1920 and 1080p horizontal 16:9 is 1920x1080).
    pub fn short_side_pixels(self) -> Option<u32> {
        match self {
            Self::P480 => Some(480),
            Self::P720 => Some(720),
            Self::P1080 => Some(1080),
            Self::Qhd2K => Some(1440),
            Self::Uhd4K => Some(2160),
            Self::Source | Self::Custom { .. } => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::P480 => "480P",
            Self::P720 => "720P",
            Self::P1080 => "1080P",
            Self::Qhd2K => "2K (1440P)",
            Self::Uhd4K => "4K (2160P)",
            Self::Source => "原始分辨率",
            Self::Custom { .. } => "自定义",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AspectRatioPreset {
    Original,
    Landscape16x9,
    Vertical9x16,
    Square1x1,
    Classic4x3,
    Portrait3x4,
    Ultrawide21x9,
    Custom { width: u32, height: u32 },
}

impl AspectRatioPreset {
    pub fn ratio(self) -> Option<(u32, u32)> {
        match self {
            Self::Original => None,
            Self::Landscape16x9 => Some((16, 9)),
            Self::Vertical9x16 => Some((9, 16)),
            Self::Square1x1 => Some((1, 1)),
            Self::Classic4x3 => Some((4, 3)),
            Self::Portrait3x4 => Some((3, 4)),
            Self::Ultrawide21x9 => Some((21, 9)),
            Self::Custom { width, height } if width > 0 && height > 0 => Some((width, height)),
            Self::Custom { .. } => Some((16, 9)),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Original => "原始比例",
            Self::Landscape16x9 => "16:9 横屏",
            Self::Vertical9x16 => "9:16 竖屏 (抖音/视频号)",
            Self::Square1x1 => "1:1 方形",
            Self::Classic4x3 => "4:3 经典",
            Self::Portrait3x4 => "3:4 小红书",
            Self::Ultrawide21x9 => "21:9 电影宽屏",
            Self::Custom { .. } => "自定义比例",
        }
    }
}

/// Round to nearest positive even integer (>= 2) for YUV 4:2:0 codec compliance.
#[inline]
pub fn align_even(value: u32) -> u32 {
    let clamped = value.max(2);
    (clamped + 1) & !1
}

/// Compute exact even `(width, height)` matching CapCut's resolution + aspect ratio behavior.
pub fn resolve_dimensions(
    resolution: ResolutionPreset,
    aspect: AspectRatioPreset,
    source_width: u32,
    source_height: u32,
) -> (u32, u32) {
    let src_w = source_width.max(2);
    let src_h = source_height.max(2);

    if let ResolutionPreset::Custom { width, height } = resolution {
        return (align_even(width), align_even(height));
    }

    let (rw, rh) = aspect.ratio().unwrap_or((src_w, src_h));

    let Some(short_side) = resolution.short_side_pixels() else {
        // Source resolution with optional aspect ratio crop/pad preservation on short side
        if aspect == AspectRatioPreset::Original {
            return (align_even(src_w), align_even(src_h));
        }
        let short = src_w.min(src_h);
        return dimensions_from_short_side(short, rw, rh);
    };

    dimensions_from_short_side(short_side, rw, rh)
}

fn dimensions_from_short_side(short_side: u32, rw: u32, rh: u32) -> (u32, u32) {
    if rw >= rh {
        // Landscape or square: height = short_side
        let h = short_side as f64;
        let w = (h * (rw as f64) / (rh as f64)).round() as u32;
        (align_even(w), align_even(short_side))
    } else {
        // Portrait (e.g. 9:16 or 3:4): width = short_side
        let w = short_side as f64;
        let h = (w * (rh as f64) / (rw as f64)).round() as u32;
        (align_even(short_side), align_even(h))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameRate {
    Fps24,
    Fps25,
    Fps30,
    Fps50,
    Fps60,
    Custom(u32),
}

impl FrameRate {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Fps24 => 24,
            Self::Fps25 => 25,
            Self::Fps30 => 30,
            Self::Fps50 => 50,
            Self::Fps60 => 60,
            Self::Custom(v) => v.clamp(1, 240),
        }
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            24 => Self::Fps24,
            25 => Self::Fps25,
            30 => Self::Fps30,
            50 => Self::Fps50,
            60 => Self::Fps60,
            other => Self::Custom(other.clamp(1, 240)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    ProRes422,
    ProResProxy,
    Mjpeg,
}

impl VideoCodec {
    /// Relative bitrate multiplier compared to H.264 for equivalent perceptual quality.
    pub fn bitrate_efficiency_factor(self) -> f64 {
        match self {
            Self::H264 => 1.0,
            Self::Hevc => 0.68,
            Self::Av1 => 0.55,
            Self::ProRes422 => 8.5,
            Self::ProResProxy => 3.0,
            Self::Mjpeg => 2.5,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::H264 => "H.264 (AVC)",
            Self::Hevc => "HEVC (H.265)",
            Self::Av1 => "AV1",
            Self::ProRes422 => "Apple ProRes 422",
            Self::ProResProxy => "Apple ProRes 422 Proxy",
            Self::Mjpeg => "Motion JPEG (All-Intra)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSpace {
    SdrRec709,
    Hdr10Pq,
    HdrHlg,
}

impl ColorSpace {
    pub fn is_hdr(self) -> bool {
        matches!(self, Self::Hdr10Pq | Self::HdrHlg)
    }

    pub fn ffmpeg_color_args(self) -> Vec<&'static str> {
        match self {
            Self::SdrRec709 => vec![
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-color_range",
                "tv",
            ],
            Self::Hdr10Pq => vec![
                "-colorspace",
                "bt2020nc",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-color_range",
                "tv",
            ],
            Self::HdrHlg => vec![
                "-colorspace",
                "bt2020nc",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "arib-std-b67",
                "-color_range",
                "tv",
            ],
        }
    }
}

/// CapCut / 剪映 bitrate tier selector ("更低 / 推荐 / 更高 / 自定义").
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BitrateTier {
    /// 更低 (compact file size, ~0.6x recommended)
    Lower,
    /// 推荐 (CapCut default balanced quality)
    Recommended,
    /// 更高 (high detail / low banding, ~1.5x recommended)
    Higher,
    /// 自定义码率 (kbps)
    CustomKbps(u32),
    /// 目标每分钟体积 (MB/min) — auto-solves exact video bitrate
    TargetMbPerMin(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RateControlMode {
    Vbr,
    Cbr,
    Crf(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioCodec {
    Aac,
    Pcm,
    Opus,
    Flac,
}

impl AudioCodec {
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Pcm => "pcm_s16le",
            Self::Opus => "libopus",
            Self::Flac => "flac",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioSampleRate {
    Hz44100,
    Hz48000,
}

impl AudioSampleRate {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Hz44100 => 44_100,
            Self::Hz48000 => 48_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSpec {
    pub codec: AudioCodec,
    pub sample_rate: AudioSampleRate,
    pub bitrate_kbps: u32,
    pub channels: u8,
}

impl Default for AudioSpec {
    fn default() -> Self {
        Self {
            codec: AudioCodec::Aac,
            sample_rate: AudioSampleRate::Hz48000,
            bitrate_kbps: 192,
            channels: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerFormat {
    Mp4,
    Mov,
    Mkv,
    Gif,
}

impl ContainerFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Mkv => "mkv",
            Self::Gif => "gif",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HardwareAccelPreference {
    Auto,
    Nvenc,
    Qsv,
    Amf,
    VideoToolbox,
    Software,
}

/// Computes CapCut / 剪映-aligned video bitrate in kbps for given output dimensions, FPS, codec, and tier.
pub fn resolve_video_bitrate_kbps(
    width: u32,
    height: u32,
    fps: u32,
    codec: VideoCodec,
    tier: BitrateTier,
    audio_bitrate_kbps: u32,
) -> u32 {
    match tier {
        BitrateTier::CustomKbps(kbps) => kbps.clamp(250, 250_000),
        BitrateTier::TargetMbPerMin(mb_per_min) => {
            // MB/min -> total kbps = mb_per_min * 8 * 1024 / 60 (using binary MiB = 1048576 bytes -> 8192 kbits / 60)
            let total_kbps = (mb_per_min.max(0.5) * 8_192.0 / 60.0).round() as u32;
            total_kbps.saturating_sub(audio_bitrate_kbps).max(250)
        }
        BitrateTier::Lower | BitrateTier::Recommended | BitrateTier::Higher => {
            // Reference baseline calibrated to CapCut / 剪映 desktop export tables for H.264 30fps:
            // 480p30: 2.5 Mbps | 720p30: 5 Mbps | 1080p30: 8 Mbps | 2K30: 16 Mbps | 4K30: 32 Mbps
            let pixels = (width as u64) * (height as u64);
            let base_h264_30fps: f64 = if pixels <= 854 * 480 {
                2_500.0
            } else if pixels <= 1280 * 720 {
                5_000.0
            } else if pixels <= 1920 * 1080 {
                8_000.0
            } else if pixels <= 2560 * 1440 {
                16_000.0
            } else {
                32_000.0
            };

            // CapCut scales ~1.45x when doubling framerate from 30 -> 60 fps
            let fps_factor = if fps <= 30 {
                (fps as f64 / 30.0).clamp(0.75, 1.0)
            } else {
                1.0 + ((fps as f64 - 30.0) / 30.0) * 0.45
            };

            let tier_factor = match tier {
                BitrateTier::Lower => 0.6,
                BitrateTier::Recommended => 1.0,
                BitrateTier::Higher => 1.5,
                _ => 1.0,
            };

            let computed =
                base_h264_30fps * fps_factor * tier_factor * codec.bitrate_efficiency_factor();
            (computed.round() as u32).clamp(300, 250_000)
        }
    }
}

/// Recording specification aligned with CapCut / 剪映 + edit-friendly GOP/memory controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSpec {
    pub preset_id: String,
    pub resolution: ResolutionPreset,
    pub aspect_ratio: AspectRatioPreset,
    pub frame_rate: FrameRate,
    pub video_codec: VideoCodec,
    pub color_space: ColorSpace,
    pub bitrate_tier: BitrateTier,
    pub rate_control: RateControlMode,
    pub audio: AudioSpec,
    pub container: ContainerFormat,
    pub hardware_accel: HardwareAccelPreference,
    /// Keyframe interval in seconds (1.0s default -> smooth instant scrubbing in editors!)
    pub keyframe_interval_sec: f32,
    /// Maximum RAM buffer budget in megabytes enforced during capture.
    pub memory_limit_mb: u32,
    /// Write moov atom at beginning (or fragmented MP4) for instant open & crash safety.
    pub faststart: bool,
    /// Optional automatic file segmentation (in seconds) for huge sessions.
    pub segment_duration_sec: Option<u32>,
}

impl Default for RecordingSpec {
    fn default() -> Self {
        CapCutPresetCatalog::compact_edit_recording()
    }
}

/// Export specification aligned with CapCut / 剪映 latest export dialog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSpec {
    pub preset_id: String,
    pub resolution: ResolutionPreset,
    pub aspect_ratio: AspectRatioPreset,
    pub frame_rate: FrameRate,
    pub video_codec: VideoCodec,
    pub color_space: ColorSpace,
    pub bitrate_tier: BitrateTier,
    pub rate_control: RateControlMode,
    pub audio: AudioSpec,
    pub container: ContainerFormat,
    pub hardware_accel: HardwareAccelPreference,
    /// Prefer stream copy (zero re-encode) when timeline has no visual transforms.
    pub smart_copy: bool,
    /// Export SRT/VTT caption sidecar alongside video when captions exist.
    pub export_captions_sidecar: bool,
    /// Keyframe interval in seconds for final deliverable.
    pub keyframe_interval_sec: f32,
    /// GIF-specific FPS (15 / 20 / 25 / 30) when `container == ContainerFormat::Gif`.
    pub gif_fps: u32,
}

impl Default for ExportSpec {
    fn default() -> Self {
        CapCutPresetCatalog::by_id("capcut-1080p30-recommended")
            .expect("builtin preset exists")
            .export
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapCutPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub export: ExportSpec,
    pub recording: RecordingSpec,
}

pub struct CapCutPresetCatalog;

impl CapCutPresetCatalog {
    /// Default edit-friendly compact recording spec:
    /// 1080p 30fps HEVC/H.264, ~25 MB/min (3.5 Mbps), 48 MB RAM cap, 1s GOP!
    pub fn compact_edit_recording() -> RecordingSpec {
        RecordingSpec {
            preset_id: "capcut-compact-edit".into(),
            resolution: ResolutionPreset::P1080,
            aspect_ratio: AspectRatioPreset::Original,
            frame_rate: FrameRate::Fps30,
            video_codec: VideoCodec::Hevc,
            color_space: ColorSpace::SdrRec709,
            bitrate_tier: BitrateTier::TargetMbPerMin(25.0),
            rate_control: RateControlMode::Vbr,
            audio: AudioSpec {
                codec: AudioCodec::Aac,
                sample_rate: AudioSampleRate::Hz48000,
                bitrate_kbps: 128,
                channels: 2,
            },
            container: ContainerFormat::Mp4,
            hardware_accel: HardwareAccelPreference::Auto,
            keyframe_interval_sec: 1.0,
            memory_limit_mb: 48,
            faststart: true,
            segment_duration_sec: None,
        }
    }

    pub fn all() -> Vec<CapCutPreset> {
        vec![
            Self::make_preset(
                "capcut-compact-edit",
                "剪映轻量剪辑录制 (1080P 30fps · 25MB/分)",
                "专为丝滑剪辑优化：1秒关键帧GOP、可控码率与48MB内存上限，拒绝大体积卡顿素材",
                "recording",
                ResolutionPreset::P1080,
                AspectRatioPreset::Original,
                FrameRate::Fps30,
                VideoCodec::Hevc,
                ColorSpace::SdrRec709,
                BitrateTier::TargetMbPerMin(25.0),
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 128,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                48,
                1.0,
            ),
            Self::make_preset(
                "capcut-ultra-light",
                "剪映超轻量录制 (720P 30fps · 10MB/分)",
                "超低体积、极速剪辑与同步：约10MB/分钟，32MB内存上限，1秒关键帧",
                "recording",
                ResolutionPreset::P720,
                AspectRatioPreset::Original,
                FrameRate::Fps30,
                VideoCodec::Hevc,
                ColorSpace::SdrRec709,
                BitrateTier::TargetMbPerMin(10.0),
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 128,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                32,
                1.0,
            ),
            Self::make_preset(
                "capcut-1080p30-recommended",
                "剪映标准推荐 (1080P 30fps H.264)",
                "对齐剪映最新版默认导出：1080P、30fps、H.264 推荐码率、Rec.709、AAC 192kbps",
                "general",
                ResolutionPreset::P1080,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps30,
                VideoCodec::H264,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec::default(),
                ContainerFormat::Mp4,
                64,
                2.0,
            ),
            Self::make_preset(
                "capcut-1080p60-high",
                "剪映高帧高画质 (1080P 60fps 更高码率)",
                "适合游戏/教程丝滑演示：1080P 60fps H.264 更高码率，AAC 256kbps",
                "general",
                ResolutionPreset::P1080,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps60,
                VideoCodec::H264,
                ColorSpace::SdrRec709,
                BitrateTier::Higher,
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 256,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                96,
                1.0,
            ),
            Self::make_preset(
                "capcut-2k60-recommended",
                "剪映 2K 60fps HEVC 推荐",
                "2560×1440 60fps H.265/HEVC，兼顾锐利画质与更小文件体积",
                "high-res",
                ResolutionPreset::Qhd2K,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps60,
                VideoCodec::Hevc,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 256,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                128,
                1.0,
            ),
            Self::make_preset(
                "capcut-4k60-hdr10",
                "剪映 4K 60fps HDR10 PQ",
                "3840×2160 60fps HEVC 10-bit BT.2020 PQ HDR10，AAC 320kbps",
                "high-res",
                ResolutionPreset::Uhd4K,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps60,
                VideoCodec::Hevc,
                ColorSpace::Hdr10Pq,
                BitrateTier::Higher,
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 320,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                192,
                1.0,
            ),
            Self::make_preset(
                "capcut-4k60-av1",
                "剪映 4K 60fps AV1 高压缩",
                "新一代 AV1 编码：同等 4K 60fps 清晰度体积比 H.264 节省约 45%",
                "high-res",
                ResolutionPreset::Uhd4K,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps60,
                VideoCodec::Av1,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec {
                    codec: AudioCodec::Opus,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 192,
                    channels: 2,
                },
                ContainerFormat::Mkv,
                128,
                2.0,
            ),
            Self::make_preset(
                "capcut-douyin-9x16-1080p60",
                "抖音 / 视频号 / 快手 竖屏 (1080×1920 60fps)",
                "9:16 竖屏短视频最佳规格，避免平台二次压损",
                "social",
                ResolutionPreset::P1080,
                AspectRatioPreset::Vertical9x16,
                FrameRate::Fps60,
                VideoCodec::H264,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec::default(),
                ContainerFormat::Mp4,
                64,
                2.0,
            ),
            Self::make_preset(
                "capcut-xiaohongshu-3x4-1080p30",
                "小红书图文视频 (1080×1440 3:4 30fps)",
                "3:4 竖屏封面比例，1080P 30fps H.264 推荐码率",
                "social",
                ResolutionPreset::P1080,
                AspectRatioPreset::Portrait3x4,
                FrameRate::Fps30,
                VideoCodec::H264,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec::default(),
                ContainerFormat::Mp4,
                64,
                2.0,
            ),
            Self::make_preset(
                "capcut-bilibili-4k60-hevc",
                "B站 4K 60fps HEVC 会员画质",
                "适配 B站二压码率天花板：3840×2160 60fps HEVC，AAC 320kbps",
                "social",
                ResolutionPreset::Uhd4K,
                AspectRatioPreset::Landscape16x9,
                FrameRate::Fps60,
                VideoCodec::Hevc,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec {
                    codec: AudioCodec::Aac,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 320,
                    channels: 2,
                },
                ContainerFormat::Mp4,
                128,
                2.0,
            ),
            Self::make_preset(
                "capcut-prores-master",
                "专业后期母版 (MOV ProRes 422 + PCM)",
                "全帧内编码母版，供剪映专业版/达芬奇/Premiere 无损级二剪",
                "pro",
                ResolutionPreset::Source,
                AspectRatioPreset::Original,
                FrameRate::Fps60,
                VideoCodec::ProRes422,
                ColorSpace::SdrRec709,
                BitrateTier::Recommended,
                AudioSpec {
                    codec: AudioCodec::Pcm,
                    sample_rate: AudioSampleRate::Hz48000,
                    bitrate_kbps: 1536,
                    channels: 2,
                },
                ContainerFormat::Mov,
                256,
                0.03,
            ),
            Self::make_preset(
                "capcut-gif-smooth",
                "动图 GIF (720P 20fps 调色板优化)",
                "双遍调色板优化 GIF，适合文档/IM 分享",
                "gif",
                ResolutionPreset::P720,
                AspectRatioPreset::Original,
                FrameRate::Custom(20),
                VideoCodec::H264,
                ColorSpace::SdrRec709,
                BitrateTier::Lower,
                AudioSpec::default(),
                ContainerFormat::Gif,
                32,
                1.0,
            ),
        ]
    }

    pub fn by_id(id: &str) -> Option<CapCutPreset> {
        Self::all().into_iter().find(|p| p.id == id)
    }

    #[allow(clippy::too_many_arguments)]
    fn make_preset(
        id: &str,
        name: &str,
        description: &str,
        category: &str,
        resolution: ResolutionPreset,
        aspect_ratio: AspectRatioPreset,
        frame_rate: FrameRate,
        video_codec: VideoCodec,
        color_space: ColorSpace,
        bitrate_tier: BitrateTier,
        audio: AudioSpec,
        container: ContainerFormat,
        memory_limit_mb: u32,
        keyframe_interval_sec: f32,
    ) -> CapCutPreset {
        CapCutPreset {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            category: category.into(),
            export: ExportSpec {
                preset_id: id.into(),
                resolution,
                aspect_ratio,
                frame_rate,
                video_codec,
                color_space,
                bitrate_tier,
                rate_control: RateControlMode::Vbr,
                audio,
                container,
                hardware_accel: HardwareAccelPreference::Auto,
                smart_copy: true,
                export_captions_sidecar: false,
                keyframe_interval_sec,
                gif_fps: if container == ContainerFormat::Gif {
                    frame_rate.as_u32().clamp(10, 30)
                } else {
                    20
                },
            },
            recording: RecordingSpec {
                preset_id: id.into(),
                resolution,
                aspect_ratio,
                frame_rate,
                video_codec,
                color_space,
                bitrate_tier,
                rate_control: RateControlMode::Vbr,
                audio,
                container,
                hardware_accel: HardwareAccelPreference::Auto,
                keyframe_interval_sec,
                memory_limit_mb,
                faststart: true,
                segment_duration_sec: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_capcut_dimensions_landscape_and_portrait() {
        assert_eq!(
            resolve_dimensions(
                ResolutionPreset::P1080,
                AspectRatioPreset::Landscape16x9,
                2560,
                1440
            ),
            (1920, 1080)
        );
        assert_eq!(
            resolve_dimensions(
                ResolutionPreset::P1080,
                AspectRatioPreset::Vertical9x16,
                1920,
                1080
            ),
            (1080, 1920)
        );
        assert_eq!(
            resolve_dimensions(
                ResolutionPreset::P1080,
                AspectRatioPreset::Portrait3x4,
                1920,
                1080
            ),
            (1080, 1440)
        );
        assert_eq!(
            resolve_dimensions(
                ResolutionPreset::Uhd4K,
                AspectRatioPreset::Landscape16x9,
                1920,
                1080
            ),
            (3840, 2160)
        );
    }

    #[test]
    fn target_mb_per_min_solves_exact_bitrate() {
        let kbps = resolve_video_bitrate_kbps(
            1920,
            1080,
            30,
            VideoCodec::Hevc,
            BitrateTier::TargetMbPerMin(15.0),
            128,
        );
        // 15 MiB/min = 2048 total kbps -> minus 128 audio = 1920 kbps
        assert_eq!(kbps, 1920);
    }

    #[test]
    fn hevc_and_av1_use_lower_bitrate_than_h264_for_same_tier() {
        let h264 = resolve_video_bitrate_kbps(
            1920,
            1080,
            30,
            VideoCodec::H264,
            BitrateTier::Recommended,
            192,
        );
        let hevc = resolve_video_bitrate_kbps(
            1920,
            1080,
            30,
            VideoCodec::Hevc,
            BitrateTier::Recommended,
            192,
        );
        let av1 = resolve_video_bitrate_kbps(
            1920,
            1080,
            30,
            VideoCodec::Av1,
            BitrateTier::Recommended,
            192,
        );
        assert!(av1 < hevc && hevc < h264);
    }

    #[test]
    fn catalog_contains_all_expected_capcut_presets() {
        let catalog = CapCutPresetCatalog::all();
        assert!(catalog.len() >= 10);
        assert!(CapCutPresetCatalog::by_id("capcut-compact-edit").is_some());
        assert!(CapCutPresetCatalog::by_id("capcut-douyin-9x16-1080p60").is_some());
        assert!(CapCutPresetCatalog::by_id("capcut-4k60-hdr10").is_some());
    }
}
