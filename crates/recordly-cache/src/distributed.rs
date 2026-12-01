//! Content-addressed Distributed Storage Engine for Recordly.
//!
//! Supports pluggable backends:
//! - `LocalFsBackend` (local disk / mounted NAS / SMB share with atomic writes)
//! - `S3CompatibleBackend` (real AWS SigV4 signed HTTP REST for S3 / MinIO / R2 / Aliyun OSS)
//! - `WebDavBackend` (HTTP WebDAV PUT / GET / HEAD / DELETE with Basic Auth)
//! - `LanPeerBackend` + `LanPeerServer` (zero-dependency HTTP/1.1 LAN studio cluster node!)
//!
//! Features BLAKE3 content-defined chunk deduplication, resumable chunked sync (skips chunks
//! already present on remote nodes), end-to-end chunk integrity verification, and GC.

use crate::manifest::{ChunkRef, ChunkingConfig, StorageManifest, content_defined_chunks};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

type HmacSha256 = Hmac<Sha256>;

pub trait StorageBackend: Send + Sync {
    fn name(&self) -> &str;
    fn has_chunk(&self, hash: &str) -> Result<bool>;
    fn put_chunk(&self, hash: &str, data: &[u8]) -> Result<()>;
    fn get_chunk(&self, hash: &str) -> Result<Vec<u8>>;
    fn delete_chunk(&self, hash: &str) -> Result<()>;
    fn put_manifest(&self, manifest: &StorageManifest) -> Result<()>;
    fn get_manifest(&self, manifest_id: &str) -> Result<StorageManifest>;
    fn list_manifests(&self) -> Result<Vec<String>>;
    fn list_chunks(&self) -> Result<Vec<String>>;
}

// ============================================================================
// 1. Local / NAS Filesystem Backend
// ============================================================================

pub struct LocalFsBackend {
    label: String,
    root: PathBuf,
}

impl LocalFsBackend {
    pub fn open(label: impl Into<String>, root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("chunks"))?;
        fs::create_dir_all(root.join("manifests"))?;
        Ok(Self {
            label: label.into(),
            root,
        })
    }

    fn chunk_path(&self, hash: &str) -> PathBuf {
        let prefix = hash.get(0..2).unwrap_or("00");
        self.root.join("chunks").join(prefix).join(hash)
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.root.join("manifests").join(format!("{id}.json"))
    }
}

impl StorageBackend for LocalFsBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn has_chunk(&self, hash: &str) -> Result<bool> {
        Ok(self.chunk_path(hash).is_file())
    }

    fn put_chunk(&self, hash: &str, data: &[u8]) -> Result<()> {
        let p = self.chunk_path(hash);
        if p.is_file() {
            return Ok(());
        }
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = p.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &p)?;
        Ok(())
    }

    fn get_chunk(&self, hash: &str) -> Result<Vec<u8>> {
        let p = self.chunk_path(hash);
        fs::read(&p).with_context(|| format!("missing chunk {hash} at {}", p.display()))
    }

    fn delete_chunk(&self, hash: &str) -> Result<()> {
        let p = self.chunk_path(hash);
        if p.is_file() {
            fs::remove_file(p)?;
        }
        Ok(())
    }

    fn put_manifest(&self, manifest: &StorageManifest) -> Result<()> {
        let p = self.manifest_path(&manifest.manifest_id);
        let tmp = p.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        fs::write(&tmp, serde_json::to_vec_pretty(manifest)?)?;
        fs::rename(&tmp, &p)?;
        Ok(())
    }

    fn get_manifest(&self, manifest_id: &str) -> Result<StorageManifest> {
        let p = self.manifest_path(manifest_id);
        let raw = fs::read_to_string(&p)
            .with_context(|| format!("manifest {manifest_id} not found at {}", p.display()))?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn list_manifests(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.root.join("manifests"))? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    out.push(stem.to_string());
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn list_chunks(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let chunks_dir = self.root.join("chunks");
        if !chunks_dir.exists() {
            return Ok(out);
        }
        for sub in fs::read_dir(chunks_dir)? {
            let sub = sub?;
            if sub.path().is_dir() {
                for item in fs::read_dir(sub.path())? {
                    let item = item?;
                    if item.path().is_file() {
                        if let Some(name) = item.file_name().to_str() {
                            if !name.contains(".tmp-") {
                                out.push(name.to_string());
                            }
                        }
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

// ============================================================================
// 2. S3-Compatible Backend (AWS S3 / MinIO / Cloudflare R2 / Aliyun OSS)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct S3BackendConfig {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(default)]
    pub key_prefix: String,
}

pub struct S3CompatibleBackend {
    label: String,
    cfg: S3BackendConfig,
    client: Client,
}

impl S3CompatibleBackend {
    pub fn new(label: impl Into<String>, cfg: S3BackendConfig) -> Result<Self> {
        let client = Client::builder().timeout(Duration::from_secs(60)).build()?;
        Ok(Self {
            label: label.into(),
            cfg,
            client,
        })
    }

    fn object_key(&self, relative: &str) -> String {
        let prefix = self.cfg.key_prefix.trim_matches('/');
        if prefix.is_empty() {
            relative.trim_start_matches('/').to_string()
        } else {
            format!("{prefix}/{}", relative.trim_start_matches('/'))
        }
    }

    /// Computes AWS Signature Version 4 headers for any S3-compatible REST request.
    fn sign_request(
        &self,
        method: &str,
        object_key: &str,
        payload: &[u8],
    ) -> Result<(String, Vec<(String, String)>)> {
        let endpoint = self.cfg.endpoint.trim_end_matches('/');
        let canonical_uri = format!("/{}/{}", self.cfg.bucket, object_key);
        let full_url = format!("{endpoint}{canonical_uri}");
        let parsed = url::Url::parse(&full_url)?;
        let host = match parsed.port() {
            Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };

        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = hex::encode(Sha256::digest(payload));

        let canonical_headers =
            format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let canonical_request_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));

        let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", self.cfg.region);
        let string_to_sign =
            format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_request_hash}");

        let k_date = hmac_sha256(
            format!("AWS4{}", self.cfg.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let k_region = hmac_sha256(&k_date, self.cfg.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.cfg.access_key_id
        );

        let headers = vec![
            ("Host".into(), host),
            ("x-amz-date".into(), amz_date),
            ("x-amz-content-sha256".into(), payload_hash),
            ("Authorization".into(), authorization),
        ];
        Ok((full_url, headers))
    }
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

impl StorageBackend for S3CompatibleBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn has_chunk(&self, hash: &str) -> Result<bool> {
        let key = self.object_key(&format!("chunks/{hash}"));
        let (url, headers) = self.sign_request("HEAD", &key, &[])?;
        let mut req = self.client.head(&url);
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        Ok(resp.status().is_success())
    }

    fn put_chunk(&self, hash: &str, data: &[u8]) -> Result<()> {
        let key = self.object_key(&format!("chunks/{hash}"));
        let (url, headers) = self.sign_request("PUT", &key, data)?;
        let mut req = self.client.put(&url).body(data.to_vec());
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        if !resp.status().is_success() {
            bail!("S3 PUT chunk failed ({}): {}", resp.status(), url);
        }
        Ok(())
    }

    fn get_chunk(&self, hash: &str) -> Result<Vec<u8>> {
        let key = self.object_key(&format!("chunks/{hash}"));
        let (url, headers) = self.sign_request("GET", &key, &[])?;
        let mut req = self.client.get(&url);
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        if !resp.status().is_success() {
            bail!("S3 GET chunk failed ({}): {}", resp.status(), url);
        }
        Ok(resp.bytes()?.to_vec())
    }

    fn delete_chunk(&self, hash: &str) -> Result<()> {
        let key = self.object_key(&format!("chunks/{hash}"));
        let (url, headers) = self.sign_request("DELETE", &key, &[])?;
        let mut req = self.client.delete(&url);
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        if !resp.status().is_success() && resp.status().as_u16() != 404 {
            bail!("S3 DELETE chunk failed ({}): {}", resp.status(), url);
        }
        Ok(())
    }

    fn put_manifest(&self, manifest: &StorageManifest) -> Result<()> {
        let body = serde_json::to_vec_pretty(manifest)?;
        let key = self.object_key(&format!("manifests/{}.json", manifest.manifest_id));
        let (url, headers) = self.sign_request("PUT", &key, &body)?;
        let mut req = self
            .client
            .put(&url)
            .header("Content-Type", "application/json")
            .body(body);
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        if !resp.status().is_success() {
            bail!("S3 PUT manifest failed ({}): {}", resp.status(), url);
        }
        Ok(())
    }

    fn get_manifest(&self, manifest_id: &str) -> Result<StorageManifest> {
        let key = self.object_key(&format!("manifests/{manifest_id}.json"));
        let (url, headers) = self.sign_request("GET", &key, &[])?;
        let mut req = self.client.get(&url);
        for (k, v) in headers {
            req = req.header(&k, &v);
        }
        let resp = req.send()?;
        if !resp.status().is_success() {
            bail!("S3 GET manifest failed ({}): {}", resp.status(), url);
        }
        Ok(resp.json()?)
    }

    fn list_manifests(&self) -> Result<Vec<String>> {
        // S3 bucket listing requires XML parsing; callers track known manifests via index/local mirror.
        Ok(Vec::new())
    }

    fn list_chunks(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

// ============================================================================
// 3. WebDAV Backend (Nextcloud / Alist / NAS WebDAV)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavBackendConfig {
    pub base_url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

pub struct WebDavBackend {
    label: String,
    cfg: WebDavBackendConfig,
    client: Client,
}

impl WebDavBackend {
    pub fn new(label: impl Into<String>, cfg: WebDavBackendConfig) -> Result<Self> {
        let client = Client::builder().timeout(Duration::from_secs(60)).build()?;
        Ok(Self {
            label: label.into(),
            cfg,
            client,
        })
    }

    fn url(&self, rel: &str) -> String {
        format!(
            "{}/{}",
            self.cfg.base_url.trim_end_matches('/'),
            rel.trim_start_matches('/')
        )
    }

    fn with_auth(
        &self,
        req: reqwest::blocking::RequestBuilder,
    ) -> reqwest::blocking::RequestBuilder {
        if let Some(user) = &self.cfg.username {
            req.basic_auth(user, self.cfg.password.as_deref())
        } else {
            req
        }
    }
}

impl StorageBackend for WebDavBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn has_chunk(&self, hash: &str) -> Result<bool> {
        let resp = self
            .with_auth(self.client.head(self.url(&format!("chunks/{hash}"))))
            .send()?;
        Ok(resp.status().is_success())
    }

    fn put_chunk(&self, hash: &str, data: &[u8]) -> Result<()> {
        let resp = self
            .with_auth(
                self.client
                    .put(self.url(&format!("chunks/{hash}")))
                    .body(data.to_vec()),
            )
            .send()?;
        if !resp.status().is_success() {
            bail!("WebDAV PUT chunk failed: {}", resp.status());
        }
        Ok(())
    }

    fn get_chunk(&self, hash: &str) -> Result<Vec<u8>> {
        let resp = self
            .with_auth(self.client.get(self.url(&format!("chunks/{hash}"))))
            .send()?;
        if !resp.status().is_success() {
            bail!("WebDAV GET chunk failed: {}", resp.status());
        }
        Ok(resp.bytes()?.to_vec())
    }

    fn delete_chunk(&self, hash: &str) -> Result<()> {
        let resp = self
            .with_auth(self.client.delete(self.url(&format!("chunks/{hash}"))))
            .send()?;
        if !resp.status().is_success() && resp.status().as_u16() != 404 {
            bail!("WebDAV DELETE chunk failed: {}", resp.status());
        }
        Ok(())
    }

    fn put_manifest(&self, manifest: &StorageManifest) -> Result<()> {
        let body = serde_json::to_vec_pretty(manifest)?;
        let resp = self
            .with_auth(
                self.client
                    .put(self.url(&format!("manifests/{}.json", manifest.manifest_id)))
                    .header("Content-Type", "application/json")
                    .body(body),
            )
            .send()?;
        if !resp.status().is_success() {
            bail!("WebDAV PUT manifest failed: {}", resp.status());
        }
        Ok(())
    }

    fn get_manifest(&self, manifest_id: &str) -> Result<StorageManifest> {
        let resp = self
            .with_auth(
                self.client
                    .get(self.url(&format!("manifests/{manifest_id}.json"))),
            )
            .send()?;
        if !resp.status().is_success() {
            bail!("WebDAV GET manifest failed: {}", resp.status());
        }
        Ok(resp.json()?)
    }

    fn list_manifests(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn list_chunks(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

// ============================================================================
// 4. LAN Peer Distributed Storage Node + HTTP Client
// ============================================================================

/// Lightweight embedded HTTP/1.1 LAN storage peer node backed by `LocalFsBackend`.
/// Allows studio machines to pool disk space and replicate Recordly chunks over LAN!
pub struct LanPeerServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LanPeerServer {
    pub fn start(bind_addr: &str, storage_root: impl AsRef<Path>) -> Result<Self> {
        let backend = Arc::new(LocalFsBackend::open("lan-node", storage_root)?);
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = shutdown.clone();

        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let b = backend.clone();
                        std::thread::spawn(move || {
                            let _ = handle_peer_http(stream, &b);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LanPeerServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_peer_http(mut stream: TcpStream, backend: &LocalFsBackend) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;

    let mut header_buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while header_buf.len() < 16_384 {
        if stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        header_buf.push(byte[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&header_buf);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        stream.read_exact(&mut body)?;
    }

    let (status, content_type, resp_body) = if let Some(hash) = path.strip_prefix("/chunks/") {
        match method {
            "HEAD" => {
                if backend.has_chunk(hash).unwrap_or(false) {
                    ("200 OK", "application/octet-stream", Vec::new())
                } else {
                    ("404 Not Found", "text/plain", Vec::new())
                }
            }
            "PUT" => match backend.put_chunk(hash, &body) {
                Ok(()) => ("201 Created", "text/plain", b"ok".to_vec()),
                Err(e) => ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
            },
            "GET" => match backend.get_chunk(hash) {
                Ok(data) => ("200 OK", "application/octet-stream", data),
                Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
            },
            "DELETE" => match backend.delete_chunk(hash) {
                Ok(()) => ("200 OK", "text/plain", b"deleted".to_vec()),
                Err(e) => ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
            },
            _ => ("405 Method Not Allowed", "text/plain", Vec::new()),
        }
    } else if path == "/manifests" && method == "GET" {
        let list = backend.list_manifests().unwrap_or_default();
        ("200 OK", "application/json", serde_json::to_vec(&list)?)
    } else if let Some(id) = path.strip_prefix("/manifests/") {
        let id = id.trim_end_matches(".json");
        match method {
            "PUT" => match serde_json::from_slice::<StorageManifest>(&body)
                .and_then(|m| backend.put_manifest(&m).map_err(|_| serde_json::Error::io(std::io::Error::other("io"))))
            {
                Ok(()) => ("201 Created", "application/json", b"{\"ok\":true}".to_vec()),
                Err(e) => ("400 Bad Request", "text/plain", e.to_string().into_bytes()),
            },
            "GET" => match backend.get_manifest(id) {
                Ok(m) => ("200 OK", "application/json", serde_json::to_vec(&m)?),
                Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
            },
            _ => ("405 Method Not Allowed", "text/plain", Vec::new()),
        }
    } else if path == "/health" {
        ("200 OK", "application/json", b"{\"status\":\"ok\"}".to_vec())
    } else {
        ("404 Not Found", "text/plain", b"unknown route".to_vec())
    };

    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp_body.len()
    );
    stream.write_all(head.as_bytes())?;
    if method != "HEAD" && !resp_body.is_empty() {
        stream.write_all(&resp_body)?;
    }
    stream.flush()?;
    Ok(())
}

pub struct LanPeerBackend {
    label: String,
    base_url: String,
    client: Client,
}

impl LanPeerBackend {
    pub fn new(label: impl Into<String>, base_url: impl Into<String>) -> Result<Self> {
        let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self {
            label: label.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            client,
        })
    }
}

impl StorageBackend for LanPeerBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn has_chunk(&self, hash: &str) -> Result<bool> {
        let resp = self
            .client
            .head(format!("{}/chunks/{hash}", self.base_url))
            .send()?;
        Ok(resp.status().is_success())
    }

    fn put_chunk(&self, hash: &str, data: &[u8]) -> Result<()> {
        let resp = self
            .client
            .put(format!("{}/chunks/{hash}", self.base_url))
            .body(data.to_vec())
            .send()?;
        if !resp.status().is_success() {
            bail!("LAN peer PUT chunk failed: {}", resp.status());
        }
        Ok(())
    }

    fn get_chunk(&self, hash: &str) -> Result<Vec<u8>> {
        let resp = self
            .client
            .get(format!("{}/chunks/{hash}", self.base_url))
            .send()?;
        if !resp.status().is_success() {
            bail!("LAN peer GET chunk failed: {}", resp.status());
        }
        Ok(resp.bytes()?.to_vec())
    }

    fn delete_chunk(&self, hash: &str) -> Result<()> {
        let resp = self
            .client
            .delete(format!("{}/chunks/{hash}", self.base_url))
            .send()?;
        if !resp.status().is_success() && resp.status().as_u16() != 404 {
            bail!("LAN peer DELETE chunk failed: {}", resp.status());
        }
        Ok(())
    }

    fn put_manifest(&self, manifest: &StorageManifest) -> Result<()> {
        let resp = self
            .client
            .put(format!("{}/manifests/{}.json", self.base_url, manifest.manifest_id))
            .json(manifest)
            .send()?;
        if !resp.status().is_success() {
            bail!("LAN peer PUT manifest failed: {}", resp.status());
        }
        Ok(())
    }

    fn get_manifest(&self, manifest_id: &str) -> Result<StorageManifest> {
        let resp = self
            .client
            .get(format!("{}/manifests/{manifest_id}.json", self.base_url))
            .send()?;
        if !resp.status().is_success() {
            bail!("LAN peer GET manifest failed: {}", resp.status());
        }
        Ok(resp.json()?)
    }

    fn list_manifests(&self) -> Result<Vec<String>> {
        let resp = self
            .client
            .get(format!("{}/manifests", self.base_url))
            .send()?;
        if !resp.status().is_success() {
            bail!("LAN peer list manifests failed: {}", resp.status());
        }
        Ok(resp.json()?)
    }

    fn list_chunks(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

// ============================================================================
// 5. Distributed Storage Coordinator (Chunking + Dedup + Replication + GC)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub manifest_id: String,
    pub total_chunks: usize,
    pub uploaded_chunks: usize,
    pub deduplicated_skipped_chunks: usize,
    pub bytes_transferred: u64,
    pub target_backends: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcReport {
    pub live_manifests: usize,
    pub referenced_chunks: usize,
    pub deleted_orphan_chunks: usize,
}

pub struct DistributedStorageEngine {
    local: Arc<dyn StorageBackend>,
    remotes: Vec<Arc<dyn StorageBackend>>,
    chunking: ChunkingConfig,
}

impl DistributedStorageEngine {
    pub fn new(local: Arc<dyn StorageBackend>) -> Self {
        Self {
            local,
            remotes: Vec::new(),
            chunking: ChunkingConfig::default(),
        }
    }

    pub fn with_chunking(mut self, chunking: ChunkingConfig) -> Self {
        self.chunking = chunking;
        self
    }

    pub fn add_remote(&mut self, remote: Arc<dyn StorageBackend>) {
        self.remotes.push(remote);
    }

    pub fn local(&self) -> &dyn StorageBackend {
        self.local.as_ref()
    }

    pub fn remote_names(&self) -> Vec<String> {
        self.remotes.iter().map(|r| r.name().to_string()).collect()
    }

    /// Stores a file into content-addressed deduplicated chunks locally and optionally replicates
    /// to all configured remote/LAN/S3/WebDAV nodes (skipping chunks remotes already have!).
    pub fn put_file(
        &self,
        file_path: impl AsRef<Path>,
        media_kind: &str,
        replicate_now: bool,
        tags: Vec<String>,
    ) -> Result<(StorageManifest, SyncReport)> {
        let path = file_path.as_ref();
        let data = fs::read(path)
            .with_context(|| format!("failed to read file {}", path.display()))?;
        let logical_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("asset.bin")
            .to_string();

        self.put_bytes(&logical_name, media_kind, &data, replicate_now, tags)
    }

    pub fn put_bytes(
        &self,
        logical_name: &str,
        media_kind: &str,
        data: &[u8],
        replicate_now: bool,
        tags: Vec<String>,
    ) -> Result<(StorageManifest, SyncReport)> {
        let ranges = content_defined_chunks(data, self.chunking);
        let mut chunks = Vec::with_capacity(ranges.len());
        let mut unique_map: HashMap<String, usize> = HashMap::new();
        let mut root_hasher = blake3::Hasher::new();

        for (start, end) in &ranges {
            let slice = &data[*start..*end];
            let hash = blake3::hash(slice).to_hex().to_string();
            root_hasher.update(hash.as_bytes());
            if !self.local.has_chunk(&hash)? {
                self.local.put_chunk(&hash, slice)?;
            }
            unique_map.entry(hash.clone()).or_insert(slice.len());
            chunks.push(ChunkRef {
                hash,
                offset: *start as u64,
                size: (end - start) as u64,
            });
        }

        let total_size = data.len() as u64;
        let unique_bytes: u64 = unique_map.values().map(|&v| v as u64).sum();
        let ratio = if unique_bytes > 0 {
            (total_size as f64) / (unique_bytes as f64)
        } else {
            1.0
        };
        let root_hash = root_hasher.finalize().to_hex().to_string();
        let manifest_id = format!("mf-{}", &root_hash[..16]);

        let manifest = StorageManifest {
            manifest_id: manifest_id.clone(),
            logical_name: logical_name.to_string(),
            media_kind: media_kind.to_string(),
            total_size,
            unique_bytes,
            dedup_ratio: format!("{ratio:.2}x"),
            root_hash,
            created_at: Utc::now(),
            chunks,
            tags,
        };
        self.local.put_manifest(&manifest)?;

        let report = if replicate_now && !self.remotes.is_empty() {
            self.sync_manifest(&manifest_id)?
        } else {
            SyncReport {
                manifest_id,
                total_chunks: manifest.chunks.len(),
                uploaded_chunks: 0,
                deduplicated_skipped_chunks: 0,
                bytes_transferred: 0,
                target_backends: Vec::new(),
            }
        };

        Ok((manifest, report))
    }

    /// Resumable, deduplicated push of a local manifest to every configured remote node.
    pub fn sync_manifest(&self, manifest_id: &str) -> Result<SyncReport> {
        let manifest = self.local.get_manifest(manifest_id)?;
        let mut uploaded = 0usize;
        let mut skipped = 0usize;
        let mut transferred = 0u64;
        let mut targets = Vec::new();

        for remote in &self.remotes {
            targets.push(remote.name().to_string());
            let mut seen = HashSet::new();
            for c in &manifest.chunks {
                if !seen.insert(c.hash.clone()) {
                    continue;
                }
                if remote.has_chunk(&c.hash)? {
                    skipped += 1;
                    continue;
                }
                let payload = self.local.get_chunk(&c.hash)?;
                remote.put_chunk(&c.hash, &payload)?;
                uploaded += 1;
                transferred += payload.len() as u64;
            }
            remote.put_manifest(&manifest)?;
        }

        Ok(SyncReport {
            manifest_id: manifest.manifest_id,
            total_chunks: manifest.chunks.len(),
            uploaded_chunks: uploaded,
            deduplicated_skipped_chunks: skipped,
            bytes_transferred: transferred,
            target_backends: targets,
        })
    }

    /// Reconstructs a file from local or any healthy remote node, verifying every chunk's BLAKE3 hash!
    pub fn fetch_to_file(&self, manifest_id: &str, dest_path: impl AsRef<Path>) -> Result<StorageManifest> {
        let manifest = self.resolve_manifest(manifest_id)?;
        let dest = dest_path.as_ref();
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        let mut out = fs::File::create(&tmp)?;

        for chunk in &manifest.chunks {
            let bytes = self.fetch_chunk_verified(&chunk.hash)?;
            out.write_all(&bytes)?;
        }
        out.flush()?;
        drop(out);
        fs::rename(&tmp, dest)?;
        Ok(manifest)
    }

    fn resolve_manifest(&self, manifest_id: &str) -> Result<StorageManifest> {
        if let Ok(m) = self.local.get_manifest(manifest_id) {
            return Ok(m);
        }
        for remote in &self.remotes {
            if let Ok(m) = remote.get_manifest(manifest_id) {
                let _ = self.local.put_manifest(&m);
                return Ok(m);
            }
        }
        bail!("manifest {manifest_id} not found on local or any remote node")
    }

    fn fetch_chunk_verified(&self, hash: &str) -> Result<Vec<u8>> {
        if let Ok(data) = self.local.get_chunk(hash) {
            if blake3::hash(&data).to_hex().as_str() == hash {
                return Ok(data);
            }
        }
        for remote in &self.remotes {
            if let Ok(data) = remote.get_chunk(hash) {
                if blake3::hash(&data).to_hex().as_str() == hash {
                    // Populate local cache on remote fetch (read-through caching!)
                    let _ = self.local.put_chunk(hash, &data);
                    return Ok(data);
                }
            }
        }
        bail!("chunk {hash} missing or failed BLAKE3 integrity verification across all nodes")
    }

    /// Mark-and-sweep garbage collection of unreferenced local chunks.
    pub fn garbage_collect_local(&self) -> Result<GcReport> {
        let manifests = self.local.list_manifests()?;
        let mut referenced = HashSet::new();
        for id in &manifests {
            if let Ok(m) = self.local.get_manifest(id) {
                for c in m.chunks {
                    referenced.insert(c.hash);
                }
            }
        }
        let all_chunks = self.local.list_chunks()?;
        let mut deleted = 0usize;
        for hash in all_chunks {
            if !referenced.contains(&hash) {
                self.local.delete_chunk(&hash)?;
                deleted += 1;
            }
        }
        Ok(GcReport {
            live_manifests: manifests.len(),
            referenced_chunks: referenced.len(),
            deleted_orphan_chunks: deleted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn lan_peer_distributed_replication_dedup_and_failover_restore() {
        let node_a_dir = tempdir().unwrap();
        let node_b_dir = tempdir().unwrap();
        let node_c_dir = tempdir().unwrap();
        let restore_dir = tempdir().unwrap();

        // Start a real HTTP LAN peer storage node on localhost ephemeral port
        let peer_server = LanPeerServer::start("127.0.0.1:0", node_b_dir.path()).unwrap();
        let peer_client = Arc::new(LanPeerBackend::new("lan-peer-1", peer_server.base_url()).unwrap());

        let local_a = Arc::new(LocalFsBackend::open("node-a", node_a_dir.path()).unwrap());
        let mut engine_a = DistributedStorageEngine::new(local_a).with_chunking(ChunkingConfig {
            min_size: 2048,
            avg_mask: (1 << 12) - 1,
            max_size: 16 * 1024,
        });
        engine_a.add_remote(peer_client.clone());

        // Create payload with repeated blocks to verify deduplication
        let mut payload = Vec::new();
        for i in 0..32u8 {
            payload.extend_from_slice(&vec![i; 4096]);
        }
        let (manifest, sync1) = engine_a
            .put_bytes("demo-recording.mp4", "video", &payload, true, vec!["raw".into()])
            .unwrap();
        assert!(sync1.uploaded_chunks > 0);
        assert_eq!(sync1.target_backends, vec!["lan-peer-1".to_string()]);

        // Re-syncing identical manifest skips 100% of chunks (deduplication!)
        let sync2 = engine_a.sync_manifest(&manifest.manifest_id).unwrap();
        assert_eq!(sync2.uploaded_chunks, 0);
        assert!(sync2.deduplicated_skipped_chunks > 0);

        // Fresh empty node C fetches & verifies the entire recording solely from LAN peer node B!
        let local_c = Arc::new(LocalFsBackend::open("node-c", node_c_dir.path()).unwrap());
        let mut engine_c = DistributedStorageEngine::new(local_c);
        engine_c.add_remote(peer_client);

        let restored_path = restore_dir.path().join("restored.mp4");
        let restored_manifest = engine_c
            .fetch_to_file(&manifest.manifest_id, &restored_path)
            .unwrap();
        assert_eq!(restored_manifest.root_hash, manifest.root_hash);
        assert_eq!(fs::read(&restored_path).unwrap(), payload);
    }
}
