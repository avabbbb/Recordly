//! `recordly` — Blazing-fast Rust CLI, Agent Tools dispatcher, LAN storage node server,
//! and MCP JSON-RPC 2.0 server for external AI agents.

mod agent_tools;
mod mcp;

use agent_tools::{SchemaFormat, default_workspace_dir, dispatch_tool, export_schemas};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use recordly_cache::LanPeerServer;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "recordly",
    version,
    about = "Recordly-RS: Ultra-fast Rust screen recorder, Snipaste screenshot suite, proxy editor, distributed storage, and AI Agent Tools / MCP CLI"
)]
struct Cli {
    /// Emit compact or pretty JSON output (always enabled for automation pipelines).
    #[arg(long, global = true, default_value_t = false)]
    json: bool,

    /// Workspace data/cache/proxy/storage root directory.
    #[arg(long, global = true, env = "RECORDLY_WORKSPACE_DIR")]
    workspace_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect GPU encoders, FFmpeg, displays, and live OS RSS memory.
    Doctor,

    /// CapCut / 剪映 latest recording & export presets.
    Presets {
        #[arg(long)]
        category: Option<String>,
    },

    /// Solve & inspect a memory/bitrate-bounded recording plan before recording.
    Plan {
        #[arg(long, default_value = "capcut-compact-edit")]
        preset: String,
        #[arg(long)]
        memory_mb: Option<u32>,
        #[arg(long)]
        bitrate_kbps: Option<u32>,
        #[arg(long)]
        target_mb_per_min: Option<f64>,
        #[arg(long, default_value_t = 1.0)]
        gop_sec: f32,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1080)]
        height: u32,
    },

    /// Record screen/region/window with strict memory MB cap, bitrate cap, and CapCut presets.
    Record {
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value = "capcut-compact-edit")]
        preset: String,
        #[arg(long, default_value_t = 5.0)]
        duration: f64,
        #[arg(long, default_value_t = 48)]
        memory_mb: u32,
        #[arg(long)]
        bitrate_kbps: Option<u32>,
        #[arg(long)]
        target_mb_per_min: Option<f64>,
        #[arg(long, default_value_t = 1.0)]
        gop_sec: f32,
        /// Optional capture region formatted as x,y,width,height
        #[arg(long)]
        region: Option<String>,
        #[arg(long)]
        window_title: Option<String>,
        /// Synthetic test pattern formatted as WIDTHxHEIGHT (for headless tests)
        #[arg(long)]
        synthetic: Option<String>,
        #[arg(long)]
        audio_device: Option<String>,
    },

    /// Full Snipaste screenshot, auto-window detection, color picker, annotation, scroll stitch & pin suite.
    Snip {
        #[command(subcommand)]
        action: SnipCommands,
    },

    /// Edit-proxy media generation & management.
    Proxy {
        #[command(subcommand)]
        action: ProxyCommands,
    },

    /// Inspect video/audio file metadata.
    Probe {
        path: PathBuf,
    },

    /// Create, inspect, edit, and export Recordly 2.0 projects.
    Project {
        #[command(subcommand)]
        action: ProjectCommands,
    },

    /// Export a project with CapCut / 剪映 presets (auto-swaps proxy -> original).
    Export {
        #[arg(short, long)]
        project: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long, default_value_t = false)]
        srt: bool,
    },

    /// Multi-tier L1 RAM + L2 NVMe mmap cache management.
    Cache {
        #[arg(long, default_value_t = false)]
        clear: bool,
    },

    /// Content-addressed distributed storage (Local/NAS, LAN Peer, S3/MinIO, WebDAV).
    Storage {
        #[command(subcommand)]
        action: StorageCommands,
    },

    /// Run real-hardware performance & RSS memory benchmarks.
    Bench {
        #[arg(long)]
        work_dir: Option<PathBuf>,
    },

    /// Export Agent Tool schemas (MCP / OpenAI / Anthropic / Gemini) or invoke tools directly.
    Tools {
        #[command(subcommand)]
        action: ToolsCommands,
    },

    /// Launch Model Context Protocol (MCP) JSON-RPC 2.0 stdio server for external AI agents.
    Mcp,
}

#[derive(Subcommand)]
enum SnipCommands {
    Capture {
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value = "display")]
        mode: String,
        #[arg(long, default_value_t = 0)]
        display: usize,
        /// Optional x,y,width,height
        #[arg(long)]
        region: Option<String>,
        #[arg(long, default_value_t = false)]
        copy: bool,
    },
    Windows {
        #[arg(long, default_value_t = false)]
        children: bool,
    },
    Color {
        #[arg(long)]
        x: i32,
        #[arg(long)]
        y: i32,
        #[arg(long)]
        image: Option<PathBuf>,
        #[arg(long)]
        magnifier_radius: Option<u32>,
    },
    Annotate {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        ops_json: String,
        #[arg(long, default_value_t = false)]
        copy: bool,
    },
    ScrollStitch {
        #[arg(long, value_delimiter = ',')]
        inputs: Vec<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 0)]
        ignore_top_header_px: u32,
    },
    Pin {
        #[arg(long)]
        image: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        clipboard: bool,
        #[arg(long, default_value_t = 1.0)]
        opacity: f32,
        #[arg(long, default_value_t = 1.0)]
        zoom: f32,
        #[arg(long, default_value_t = 0)]
        rotate: u8,
        #[arg(long, default_value_t = false)]
        click_through: bool,
        #[arg(long, default_value_t = true)]
        spawn_window: bool,
    },
}

#[derive(Subcommand)]
enum ProxyCommands {
    Create {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long, default_value = "540p")]
        quality: String,
        #[arg(long, default_value = "h264")]
        codec: String,
        #[arg(long, default_value_t = false)]
        all_intra: bool,
    },
    Stats,
    Clear,
}

#[derive(Subcommand)]
enum ProjectCommands {
    Create {
        #[arg(long)]
        video: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = true)]
        with_proxy: bool,
        #[arg(long, default_value = "540p")]
        proxy_quality: String,
    },
    Edit {
        #[arg(short, long)]
        project: PathBuf,
        #[arg(long)]
        command_json: String,
    },
}

#[derive(Subcommand)]
enum StorageCommands {
    Put {
        #[arg(short, long)]
        file: PathBuf,
        #[arg(long, default_value = "video")]
        kind: String,
        #[arg(long)]
        peer: Vec<String>,
        #[arg(long)]
        tags: Vec<String>,
    },
    Fetch {
        #[arg(long)]
        manifest: String,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        peer: Vec<String>,
    },
    List,
    Gc,
    /// Start an HTTP LAN peer storage cluster node.
    Serve {
        #[arg(long, default_value = "127.0.0.1:9876")]
        bind: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSchemaFormat {
    Mcp,
    Openai,
    Anthropic,
    Gemini,
}

#[derive(Subcommand)]
enum ToolsCommands {
    /// Print Agent Tool JSON schemas for MCP, OpenAI, Anthropic, or Gemini.
    Schema {
        #[arg(long, value_enum, default_value_t = CliSchemaFormat::Mcp)]
        format: CliSchemaFormat,
    },
    /// Directly call any Recordly Agent Tool by name with JSON arguments.
    Call {
        name: String,
        #[arg(long, default_value = "{}")]
        args: String,
    },
}

fn parse_region(raw: &str) -> Result<Value> {
    let parts: Vec<i64> = raw
        .split(',')
        .map(|p| p.trim().parse::<i64>())
        .collect::<std::result::Result<_, _>>()
        .context("region must be formatted as x,y,width,height")?;
    if parts.len() != 4 {
        anyhow::bail!("region must have 4 comma-separated integers: x,y,width,height");
    }
    Ok(json!({ "x": parts[0], "y": parts[1], "width": parts[2], "height": parts[3] }))
}

fn parse_size_xy(raw: &str) -> Result<Value> {
    let (w, h) = raw
        .split_once('x')
        .or_else(|| raw.split_once('X'))
        .context("synthetic size must be formatted as WIDTHxHEIGHT")?;
    Ok(json!({ "width": w.trim().parse::<u32>()?, "height": h.trim().parse::<u32>()? }))
}

fn emit(val: &Value, compact_json: bool) -> Result<()> {
    if compact_json {
        println!("{}", serde_json::to_string(val)?);
    } else {
        println!("{}", serde_json::to_string_pretty(val)?);
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let workspace = cli.workspace_dir.unwrap_or_else(default_workspace_dir);

    let result: Value = match cli.command {
        Commands::Doctor => dispatch_tool("recordly_doctor", &json!({}), &workspace)?,
        Commands::Presets { category } => {
            dispatch_tool("recordly_presets_list", &json!({ "category": category }), &workspace)?
        }
        Commands::Plan {
            preset,
            memory_mb,
            bitrate_kbps,
            target_mb_per_min,
            gop_sec,
            width,
            height,
        } => dispatch_tool(
            "recordly_recording_plan",
            &json!({
                "presetId": preset,
                "memoryLimitMb": memory_mb,
                "videoBitrateKbps": bitrate_kbps,
                "targetMbPerMin": target_mb_per_min,
                "keyframeIntervalSec": gop_sec,
                "sourceWidth": width,
                "sourceHeight": height,
            }),
            &workspace,
        )?,
        Commands::Record {
            output,
            preset,
            duration,
            memory_mb,
            bitrate_kbps,
            target_mb_per_min,
            gop_sec,
            region,
            window_title,
            synthetic,
            audio_device,
        } => {
            let mut obj = json!({
                "outputPath": output,
                "presetId": preset,
                "durationSec": duration,
                "memoryLimitMb": memory_mb,
                "videoBitrateKbps": bitrate_kbps,
                "targetMbPerMin": target_mb_per_min,
                "keyframeIntervalSec": gop_sec,
                "windowTitle": window_title,
                "audioDevice": audio_device,
            });
            if let Some(r) = region {
                obj["region"] = parse_region(&r)?;
            }
            if let Some(s) = synthetic {
                obj["synthetic"] = parse_size_xy(&s)?;
            }
            dispatch_tool("recordly_record_screen", &obj, &workspace)?
        }
        Commands::Snip { action } => match action {
            SnipCommands::Capture {
                output,
                mode,
                display,
                region,
                copy,
            } => {
                let mut obj = json!({
                    "outputPath": output,
                    "mode": mode,
                    "displayIndex": display,
                    "copyToClipboard": copy,
                });
                if let Some(r) = region {
                    if mode != "synthetic" {
                        obj["mode"] = json!("region");
                    }
                    obj["region"] = parse_region(&r)?;
                }
                dispatch_tool("recordly_snip_capture", &obj, &workspace)?
            }
            SnipCommands::Windows { children } => dispatch_tool(
                "recordly_snip_windows",
                &json!({ "includeChildElements": children }),
                &workspace,
            )?,
            SnipCommands::Color {
                x,
                y,
                image,
                magnifier_radius,
            } => dispatch_tool(
                "recordly_snip_color_pick",
                &json!({ "x": x, "y": y, "imagePath": image, "magnifierRadius": magnifier_radius }),
                &workspace,
            )?,
            SnipCommands::Annotate {
                input,
                output,
                ops_json,
                copy,
            } => {
                let shapes: Value = serde_json::from_str(&ops_json)?;
                dispatch_tool(
                    "recordly_snip_annotate",
                    &json!({ "inputPath": input, "outputPath": output, "shapes": shapes, "copyToClipboard": copy }),
                    &workspace,
                )?
            }
            SnipCommands::ScrollStitch {
                inputs,
                output,
                ignore_top_header_px,
            } => dispatch_tool(
                "recordly_snip_scroll_stitch",
                &json!({ "inputPaths": inputs, "outputPath": output, "ignoreTopHeaderPx": ignore_top_header_px }),
                &workspace,
            )?,
            SnipCommands::Pin {
                image,
                clipboard,
                opacity,
                zoom,
                rotate,
                click_through,
                spawn_window,
            } => dispatch_tool(
                "recordly_snip_pin",
                &json!({
                    "imagePath": image,
                    "fromClipboard": clipboard,
                    "opacity": opacity,
                    "zoom": zoom,
                    "rotationQuarterTurns": rotate,
                    "clickThrough": click_through,
                    "spawnWindow": spawn_window,
                }),
                &workspace,
            )?,
        },
        Commands::Proxy { action } => match action {
            ProxyCommands::Create {
                input,
                quality,
                codec,
                all_intra,
            } => dispatch_tool(
                "recordly_proxy_create",
                &json!({ "inputPath": input, "quality": quality, "codec": codec, "allIntra": all_intra }),
                &workspace,
            )?,
            ProxyCommands::Stats => {
                dispatch_tool("recordly_cache_stats", &json!({ "clear": false }), &workspace)?
            }
            ProxyCommands::Clear => {
                dispatch_tool("recordly_cache_stats", &json!({ "clear": true }), &workspace)?
            }
        },
        Commands::Probe { path } => {
            dispatch_tool("recordly_media_probe", &json!({ "path": path }), &workspace)?
        }
        Commands::Project { action } => match action {
            ProjectCommands::Create {
                video,
                output,
                with_proxy,
                proxy_quality,
            } => dispatch_tool(
                "recordly_project_create",
                &json!({ "videoPath": video, "projectPath": output, "withProxy": with_proxy, "proxyQuality": proxy_quality }),
                &workspace,
            )?,
            ProjectCommands::Edit {
                project,
                command_json,
            } => {
                let cmd: Value = serde_json::from_str(&command_json)?;
                dispatch_tool(
                    "recordly_project_edit",
                    &json!({ "projectPath": project, "command": cmd }),
                    &workspace,
                )?
            }
        },
        Commands::Export {
            project,
            output,
            preset,
            srt,
        } => dispatch_tool(
            "recordly_project_export",
            &json!({ "projectPath": project, "outputPath": output, "presetId": preset, "exportCaptionsSidecar": srt }),
            &workspace,
        )?,
        Commands::Cache { clear } => {
            dispatch_tool("recordly_cache_stats", &json!({ "clear": clear }), &workspace)?
        }
        Commands::Storage { action } => match action {
            StorageCommands::Put {
                file,
                kind,
                peer,
                tags,
            } => dispatch_tool(
                "recordly_storage_sync",
                &json!({ "action": "put", "filePath": file, "mediaKind": kind, "lanPeerUrls": peer, "tags": tags }),
                &workspace,
            )?,
            StorageCommands::Fetch {
                manifest,
                output,
                peer,
            } => dispatch_tool(
                "recordly_storage_sync",
                &json!({ "action": "fetch", "manifestId": manifest, "outputPath": output, "lanPeerUrls": peer }),
                &workspace,
            )?,
            StorageCommands::List => dispatch_tool(
                "recordly_storage_sync",
                &json!({ "action": "list" }),
                &workspace,
            )?,
            StorageCommands::Gc => dispatch_tool(
                "recordly_storage_sync",
                &json!({ "action": "gc" }),
                &workspace,
            )?,
            StorageCommands::Serve { bind, dir } => {
                let root = dir.unwrap_or_else(|| workspace.join("lan-peer-node"));
                let server = LanPeerServer::start(&bind, &root)?;
                let info = json!({
                    "status": "serving",
                    "url": server.base_url(),
                    "storageRoot": root,
                });
                emit(&info, cli.json)?;
                // Block indefinitely until interrupted
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3600));
                }
            }
        },
        Commands::Bench { work_dir } => dispatch_tool(
            "recordly_benchmark",
            &json!({ "workDir": work_dir }),
            &workspace,
        )?,
        Commands::Tools { action } => match action {
            ToolsCommands::Schema { format } => {
                let fmt = match format {
                    CliSchemaFormat::Mcp => SchemaFormat::Mcp,
                    CliSchemaFormat::Openai => SchemaFormat::OpenAi,
                    CliSchemaFormat::Anthropic => SchemaFormat::Anthropic,
                    CliSchemaFormat::Gemini => SchemaFormat::Gemini,
                };
                export_schemas(fmt)
            }
            ToolsCommands::Call { name, args } => {
                let parsed: Value = serde_json::from_str(&args)?;
                dispatch_tool(&name, &parsed, &workspace)?
            }
        },
        Commands::Mcp => {
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            return mcp::serve_mcp_stdio(stdin.lock(), stdout.lock(), &workspace);
        }
    };

    emit(&result, cli.json)
}
