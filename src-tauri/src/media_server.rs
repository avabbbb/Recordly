//! Zero-copy O(1)-RAM local HTTP/1.1 Range streaming media server for WebView2 `<video>` playback.
//!
//! Serves local MP4/MOV/MKV/WebM/PNG/JPEG/WAV files over `http://127.0.0.1:<port>/media?path=...`
//! with full `206 Partial Content` Range seeking and CORS headers, using a constant 256 KiB copy
//! buffer regardless of file size (even 20 GB 4K recordings).

use anyhow::Result;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct LocalMediaServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
}

impl LocalMediaServer {
    pub fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = shutdown.clone();

        std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || {
                            let _ = handle_client(stream);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self { addr, shutdown })
    }

    pub fn media_url_for(&self, file_path: &str) -> String {
        let encoded: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("path", file_path)
            .finish();
        format!("http://{}/media?{encoded}", self.addr)
    }
}

impl Drop for LocalMediaServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

fn content_type_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a" | "aac") => "audio/mp4",
        Some("ogg" | "opus") => "audio/ogg",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn parse_range(header: &str, total: u64) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    if total == 0 {
        return None;
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn handle_client(mut stream: TcpStream) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let mut req_buf = Vec::with_capacity(1024);
    let mut b = [0u8; 1];
    while req_buf.len() < 16_384 {
        if stream.read(&mut b)? == 0 {
            return Ok(());
        }
        req_buf.push(b[0]);
        if req_buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    let req_text = String::from_utf8_lossy(&req_buf);
    let mut lines = req_text.lines();
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: Range\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    }

    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }

    let parsed = url::Url::parse(&format!("http://127.0.0.1{raw_target}")).ok();
    let file_path = parsed.and_then(|u| {
        u.query_pairs()
            .find(|(k, _)| k == "path")
            .map(|(_, v)| v.into_owned())
    });

    let Some(file_path) = file_path else {
        let resp = "HTTP/1.1 400 Bad Request\r\nContent-Length: 12\r\nConnection: close\r\n\r\nmissing path";
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    };

    let path = Path::new(&file_path);
    let Ok(mut file) = File::open(path) else {
        let resp = "HTTP/1.1 404 Not Found\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found";
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    };

    let total_len = file.metadata()?.len();
    let mime = content_type_for(path);

    let (status_line, start, end) = if let Some(rh) = range_header {
        if let Some((s, e)) = parse_range(&rh, total_len) {
            ("HTTP/1.1 206 Partial Content", s, e)
        } else {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total_len}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(resp.as_bytes())?;
            return Ok(());
        }
    } else if total_len == 0 {
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: 0\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    } else {
        ("HTTP/1.1 200 OK", 0, total_len - 1)
    };

    let content_len = end - start + 1;
    let mut header = format!(
        "{status_line}\r\nContent-Type: {mime}\r\nContent-Length: {content_len}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-cache\r\nConnection: close\r\n"
    );
    if status_line.contains("206") {
        header.push_str(&format!("Content-Range: bytes {start}-{end}/{total_len}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes())?;

    if method == "HEAD" {
        stream.flush()?;
        return Ok(());
    }

    file.seek(SeekFrom::Start(start))?;
    let mut remaining = content_len;
    let mut buf = vec![0u8; 256 * 1024];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        if stream.write_all(&buf[..n]).is_err() {
            break;
        }
        remaining -= n as u64;
    }
    let _ = stream.flush();
    Ok(())
}
