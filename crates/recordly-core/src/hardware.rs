//! FFmpeg binary discovery & GPU hardware encoder capability probing (NVENC / QSV / AMF / VT).

use crate::specs::{ColorSpace, HardwareAccelPreference, VideoCodec};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareCapabilities {
    pub ffmpeg_path: Option<PathBuf>,
    pub ffprobe_path: Option<PathBuf>,
    pub cpu_logical_cores: usize,
    pub hwaccels: Vec<String>,
    pub encoders: Vec<String>,
    pub has_nvenc_h264: bool,
    pub has_nvenc_hevc: bool,
    pub has_nvenc_av1: bool,
    pub has_qsv_h264: bool,
    pub has_qsv_hevc: bool,
    pub has_amf_h264: bool,
    pub has_amf_hevc: bool,
    pub has_videotoolbox: bool,
    pub has_ddagrab: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedEncoder {
    pub ffmpeg_encoder: String,
    pub backend: String,
    pub is_hardware: bool,
    pub pixel_format: String,
    pub extra_args: Vec<String>,
}

/// Applies `CREATE_NO_WINDOW` on Windows so spawned FFmpeg/FFprobe helpers never flash a console window.
pub fn configure_background_command(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn find_binary(name: &str, env_override: &str) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(env_override) {
        let p = PathBuf::from(explicit);
        if p.exists() {
            return Some(p);
        }
    }

    let exe_name = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // Check common Windows locations
    #[cfg(windows)]
    {
        for fallback in [
            format!(r"H:\ffmpeg\bin\{exe_name}"),
            format!(r"C:\ffmpeg\bin\{exe_name}"),
        ] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

/// Probe FFmpeg/FFprobe availability, GPU encoders, and capture filters.
pub fn detect_hardware() -> HardwareCapabilities {
    let ffmpeg_path = find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH");
    let ffprobe_path = find_binary("ffprobe", "RECORDLY_FFPROBE_PATH");
    let cpu_logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let mut hwaccels = Vec::new();
    let mut encoders = Vec::new();
    let mut has_ddagrab = false;

    if let Some(ffmpeg) = &ffmpeg_path {
        let mut c1 = Command::new(ffmpeg);
        configure_background_command(&mut c1).args(["-hide_banner", "-hwaccels"]);
        if let Ok(out) = c1.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().skip(1) {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.contains(':') {
                    hwaccels.push(trimmed.to_string());
                }
            }
        }

        let mut c2 = Command::new(ffmpeg);
        configure_background_command(&mut c2).args(["-hide_banner", "-encoders"]);
        if let Ok(out) = c2.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.len() > 8 && (trimmed.starts_with('V') || trimmed.starts_with('A')) {
                    if let Some(name) = trimmed.split_whitespace().nth(1) {
                        if name != "=" && !name.starts_with('-') {
                            encoders.push(name.to_string());
                        }
                    }
                }
            }
        }

        let mut c3 = Command::new(ffmpeg);
        configure_background_command(&mut c3).args(["-hide_banner", "-filters"]);
        if let Ok(out) = c3.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            has_ddagrab = text.contains("ddagrab");
        }
    }

    let has = |enc: &str| encoders.iter().any(|e| e == enc);

    HardwareCapabilities {
        ffmpeg_path,
        ffprobe_path,
        cpu_logical_cores,
        has_nvenc_h264: has("h264_nvenc"),
        has_nvenc_hevc: has("hevc_nvenc"),
        has_nvenc_av1: has("av1_nvenc"),
        has_qsv_h264: has("h264_qsv"),
        has_qsv_hevc: has("hevc_qsv"),
        has_amf_h264: has("h264_amf"),
        has_amf_hevc: has("hevc_amf"),
        has_videotoolbox: has("h264_videotoolbox") || has("hevc_videotoolbox"),
        has_ddagrab,
        hwaccels,
        encoders,
    }
}

impl HardwareCapabilities {
    /// Selects the fastest compatible FFmpeg video encoder for a requested codec + accel preference.
    pub fn resolve_encoder(
        &self,
        codec: VideoCodec,
        pref: HardwareAccelPreference,
        color_space: ColorSpace,
    ) -> ResolvedEncoder {
        let hdr = color_space.is_hdr();
        let pix_fmt_10 = if hdr { "p010le" } else { "yuv420p" };
        let sw_pix_fmt = if hdr { "yuv420p10le" } else { "yuv420p" };

        let allow_nvenc = matches!(pref, HardwareAccelPreference::Auto | HardwareAccelPreference::Nvenc);
        let allow_qsv = matches!(pref, HardwareAccelPreference::Auto | HardwareAccelPreference::Qsv);
        let allow_amf = matches!(pref, HardwareAccelPreference::Auto | HardwareAccelPreference::Amf);
        let allow_vt = matches!(
            pref,
            HardwareAccelPreference::Auto | HardwareAccelPreference::VideoToolbox
        );

        match codec {
            VideoCodec::H264 => {
                if allow_nvenc && self.has_nvenc_h264 && !hdr {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "h264_nvenc".into(),
                        backend: "nvenc".into(),
                        is_hardware: true,
                        pixel_format: "yuv420p".into(),
                        extra_args: vec!["-preset".into(), "p4".into(), "-tune".into(), "hq".into()],
                    };
                }
                if allow_qsv && self.has_qsv_h264 && !hdr {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "h264_qsv".into(),
                        backend: "qsv".into(),
                        is_hardware: true,
                        pixel_format: "nv12".into(),
                        extra_args: vec!["-preset".into(), "veryfast".into()],
                    };
                }
                if allow_amf && self.has_amf_h264 && !hdr {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "h264_amf".into(),
                        backend: "amf".into(),
                        is_hardware: true,
                        pixel_format: "yuv420p".into(),
                        extra_args: vec!["-quality".into(), "balanced".into()],
                    };
                }
                if allow_vt && self.has_videotoolbox {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "h264_videotoolbox".into(),
                        backend: "videotoolbox".into(),
                        is_hardware: true,
                        pixel_format: "yuv420p".into(),
                        extra_args: Vec::new(),
                    };
                }
                ResolvedEncoder {
                    ffmpeg_encoder: "libx264".into(),
                    backend: "software".into(),
                    is_hardware: false,
                    pixel_format: sw_pix_fmt.into(),
                    extra_args: vec!["-preset".into(), "veryfast".into()],
                }
            }
            VideoCodec::Hevc => {
                if allow_nvenc && self.has_nvenc_hevc {
                    let mut args = vec!["-preset".into(), "p4".into(), "-tag:v".into(), "hvc1".into()];
                    if hdr {
                        args.extend(["-profile:v".into(), "main10".into()]);
                    }
                    return ResolvedEncoder {
                        ffmpeg_encoder: "hevc_nvenc".into(),
                        backend: "nvenc".into(),
                        is_hardware: true,
                        pixel_format: pix_fmt_10.into(),
                        extra_args: args,
                    };
                }
                if allow_qsv && self.has_qsv_hevc {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "hevc_qsv".into(),
                        backend: "qsv".into(),
                        is_hardware: true,
                        pixel_format: if hdr { "p010le" } else { "nv12" }.into(),
                        extra_args: vec!["-tag:v".into(), "hvc1".into()],
                    };
                }
                if allow_amf && self.has_amf_hevc {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "hevc_amf".into(),
                        backend: "amf".into(),
                        is_hardware: true,
                        pixel_format: "yuv420p".into(),
                        extra_args: vec!["-tag:v".into(), "hvc1".into()],
                    };
                }
                ResolvedEncoder {
                    ffmpeg_encoder: "libx265".into(),
                    backend: "software".into(),
                    is_hardware: false,
                    pixel_format: sw_pix_fmt.into(),
                    extra_args: vec![
                        "-preset".into(),
                        "veryfast".into(),
                        "-tag:v".into(),
                        "hvc1".into(),
                    ],
                }
            }
            VideoCodec::Av1 => {
                if allow_nvenc && self.has_nvenc_av1 {
                    return ResolvedEncoder {
                        ffmpeg_encoder: "av1_nvenc".into(),
                        backend: "nvenc".into(),
                        is_hardware: true,
                        pixel_format: pix_fmt_10.into(),
                        extra_args: vec!["-preset".into(), "p4".into()],
                    };
                }
                ResolvedEncoder {
                    ffmpeg_encoder: "libsvtav1".into(),
                    backend: "software".into(),
                    is_hardware: false,
                    pixel_format: sw_pix_fmt.into(),
                    extra_args: vec!["-preset".into(), "8".into()],
                }
            }
            VideoCodec::ProRes422 => ResolvedEncoder {
                ffmpeg_encoder: "prores_ks".into(),
                backend: "software".into(),
                is_hardware: false,
                pixel_format: "yuv422p10le".into(),
                extra_args: vec!["-profile:v".into(), "2".into()],
            },
            VideoCodec::ProResProxy => ResolvedEncoder {
                ffmpeg_encoder: "prores_ks".into(),
                backend: "software".into(),
                is_hardware: false,
                pixel_format: "yuv422p10le".into(),
                extra_args: vec!["-profile:v".into(), "0".into()],
            },
            VideoCodec::Mjpeg => ResolvedEncoder {
                ffmpeg_encoder: "mjpeg".into(),
                backend: "software".into(),
                is_hardware: false,
                pixel_format: "yuvj420p".into(),
                extra_args: vec!["-q:v".into(), "5".into()],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hardware_without_panicking() {
        let hw = detect_hardware();
        assert!(hw.cpu_logical_cores >= 1);
        let enc = hw.resolve_encoder(
            VideoCodec::H264,
            HardwareAccelPreference::Software,
            ColorSpace::SdrRec709,
        );
        assert_eq!(enc.ffmpeg_encoder, "libx264");
        assert!(!enc.is_hardware);
    }
}
