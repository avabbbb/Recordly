//! End-to-end CLI & MCP process integration tests for the compiled `recordly` binary.

use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn recordly_bin() -> &'static str {
    env!("CARGO_BIN_EXE_recordly")
}

fn run_json(workspace: &std::path::Path, args: &[&str]) -> Value {
    let out = Command::new(recordly_bin())
        .arg("--json")
        .arg("--workspace-dir")
        .arg(workspace)
        .args(args)
        .output()
        .expect("failed to execute recordly CLI");
    assert!(
        out.status.success(),
        "command {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("CLI stdout was not valid JSON")
}

#[test]
fn cli_full_pipeline_record_proxy_edit_export_storage_snip_and_schemas() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");

    // 1. Doctor & CapCut Presets & Memory/Bitrate Recording Plan
    let doc = run_json(&ws, &["doctor"]);
    assert!(doc["hardware"]["cpuLogicalCores"].as_u64().unwrap() >= 1);
    assert!(doc["processMemory"]["workingSetMb"].as_f64().unwrap() >= 0.0);

    let presets = run_json(&ws, &["presets"]);
    assert!(presets["count"].as_u64().unwrap() >= 12);

    let plan = run_json(
        &ws,
        &[
            "plan",
            "--preset",
            "capcut-compact-edit",
            "--memory-mb",
            "24",
            "--target-mb-per-min",
            "12",
            "--gop-sec",
            "1.0",
        ],
    );
    assert_eq!(plan["memoryLimitMb"], 24);
    assert_eq!(plan["gopFrames"], 30);

    // 2. Agent Tool Schemas for ALL 4 ecosystems (MCP / OpenAI / Anthropic / Gemini)
    for (fmt, key) in [
        ("mcp", "tools"),
        ("openai", "tools"),
        ("anthropic", "tools"),
        ("gemini", "functionDeclarations"),
    ] {
        let schema = run_json(&ws, &["tools", "schema", "--format", fmt]);
        assert!(
            schema[key].as_array().unwrap().len() >= 18,
            "expected >= 18 tools for format {fmt}"
        );
    }

    // 3. Snipaste capture (synthetic fallback for locked/headless Windows sessions) + color pick + annotate + windows enumeration
    let wins = run_json(&ws, &["snip", "windows"]);
    assert!(wins["displays"].as_array().unwrap().len() >= 1);

    let shot = dir.path().join("shot.png");
    let cap = run_json(
        &ws,
        &[
            "snip",
            "capture",
            "--mode",
            "synthetic",
            "--region",
            "0,0,160,120",
            "--output",
            shot.to_str().unwrap(),
        ],
    );
    assert_eq!(cap["width"], 160);
    assert_eq!(cap["height"], 120);
    assert!(shot.is_file());

    let color = run_json(
        &ws,
        &[
            "snip",
            "color",
            "--x",
            "10",
            "--y",
            "10",
            "--image",
            shot.to_str().unwrap(),
            "--magnifier-radius",
            "2",
        ],
    );
    assert_eq!(color["side"], 5);
    assert!(color["centerColor"]["hex"].as_str().unwrap().starts_with('#'));

    let annotated = dir.path().join("shot_annotated.png");
    let ops = r#"[{"tool":"arrow","x1":10,"y1":10,"x2":120,"y2":80,"stroke_width":4,"head_size":16,"color":{"r":239,"g":68,"b":68,"a":255}},{"tool":"numbered-step","cx":40,"cy":40,"number":1,"radius":14,"color":{"r":239,"g":68,"b":68,"a":255},"text_color":{"r":255,"g":255,"b":255,"a":255}}]"#;
    let ann_res = run_json(
        &ws,
        &[
            "snip",
            "annotate",
            "--input",
            shot.to_str().unwrap(),
            "--output",
            annotated.to_str().unwrap(),
            "--ops-json",
            ops,
        ],
    );
    assert_eq!(ann_res["annotationCount"], 2);
    assert!(annotated.is_file());

    // 4. Compact Recording -> Project + Proxy -> Timeline Edit -> CapCut Export + SRT -> Distributed Storage
    let raw_mp4 = dir.path().join("raw.mp4");
    let rec = run_json(
        &ws,
        &[
            "record",
            "--synthetic",
            "1280x720",
            "--duration",
            "2",
            "--memory-mb",
            "32",
            "--target-mb-per-min",
            "10",
            "--output",
            raw_mp4.to_str().unwrap(),
        ],
    );
    assert!(raw_mp4.is_file());
    assert!(rec["actualSizeMb"].as_f64().unwrap() < 1.5);

    let proj_path = dir.path().join("demo.recordly");
    let proj = run_json(
        &ws,
        &[
            "project",
            "create",
            "--video",
            raw_mp4.to_str().unwrap(),
            "--output",
            proj_path.to_str().unwrap(),
            "--proxy-quality",
            "360p",
        ],
    );
    assert_eq!(proj["status"]["proxyActive"], true);

    let edit_cmd = r#"{"type":"add-caption","id":"c1","startMs":0,"endMs":1500,"text":"Recordly Rust CLI"}"#;
    let edited = run_json(
        &ws,
        &[
            "project",
            "edit",
            "--project",
            proj_path.to_str().unwrap(),
            "--command-json",
            edit_cmd,
        ],
    );
    assert_eq!(edited["applied"], true);
    assert_eq!(edited["status"]["captionCount"], 1);

    let exported = dir.path().join("final_douyin.mp4");
    let exp = run_json(
        &ws,
        &[
            "export",
            "--project",
            proj_path.to_str().unwrap(),
            "--output",
            exported.to_str().unwrap(),
            "--preset",
            "capcut-douyin-9x16-1080p60",
            "--srt",
        ],
    );
    assert!(exported.is_file());
    assert_eq!(exp["swappedFromProxy"], true);
    assert_eq!(exp["width"], 1080);
    assert_eq!(exp["height"], 1920);
    assert!(exp["captionSidecarPath"].is_string());

    // 5. Distributed Storage put + verified fetch + GC
    let stored = run_json(
        &ws,
        &[
            "storage",
            "put",
            "--file",
            exported.to_str().unwrap(),
            "--tags",
            "final",
        ],
    );
    let mid = stored["manifest"]["manifestId"].as_str().unwrap().to_string();
    let restored = dir.path().join("restored_final.mp4");
    let _ = run_json(
        &ws,
        &[
            "storage",
            "fetch",
            "--manifest",
            &mid,
            "--output",
            restored.to_str().unwrap(),
        ],
    );
    assert_eq!(
        std::fs::read(&exported).unwrap(),
        std::fs::read(&restored).unwrap()
    );
    let gc = run_json(&ws, &["storage", "gc"]);
    assert_eq!(gc["liveManifests"], 1);
}

#[test]
fn cli_mcp_subprocess_serves_real_jsonrpc_stdio() {
    let dir = tempdir().unwrap();
    let mut child = Command::new(recordly_bin())
        .arg("--workspace-dir")
        .arg(dir.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn recordly mcp");

    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"recordly_doctor","arguments":{{}}}}}}"#
        )
        .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let responses: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "recordly-rs");
    assert!(responses[1]["result"]["tools"].as_array().unwrap().len() >= 18);
    assert_eq!(responses[2]["result"]["isError"], false);
}
