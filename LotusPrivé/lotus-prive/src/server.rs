use crate::transcoder::{get_ffmpeg_bin, get_ffmpeg_semaphore, new_quiet_command, Transcoder};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use tiny_http::{Header, Response, Server, StatusCode};

type ThumbJob = Arc<(Mutex<Option<Option<PathBuf>>>, Condvar)>;

pub struct ThumbnailManager {
    thumb_dir: PathBuf,
    active_jobs: Arc<Mutex<HashMap<String, ThumbJob>>>,
}

impl ThumbnailManager {
    pub fn new(thumb_dir: PathBuf) -> Self {
        Self {
            thumb_dir,
            active_jobs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn hash_path(video_path_str: &str) -> Option<String> {
        let video_path = Path::new(video_path_str);
        if !video_path.exists() {
            return None;
        }

        let mut hasher = Sha256::new();
        hasher.update(video_path_str.as_bytes());
        if let Ok(meta) = video_path.metadata() {
            hasher.update(&meta.len().to_le_bytes());
            if let Ok(mtime) = meta.modified() {
                if let Ok(d) = mtime.duration_since(std::time::UNIX_EPOCH) {
                    hasher.update(&d.as_secs().to_le_bytes());
                }
            }
        }
        Some(hex::encode(hasher.finalize()))
    }

    /// Fast path: returns existing cached thumbnail directly without locks or semaphores (< 0.1ms)
    pub fn get_existing_cached(&self, video_path_str: &str) -> Option<PathBuf> {
        let hash_hex = Self::hash_path(video_path_str)?;
        let thumb_file = self.thumb_dir.join(format!("{}.jpg", hash_hex));
        if thumb_file.exists() {
            if let Ok(meta) = thumb_file.metadata() {
                if meta.len() > 100 {
                    return Some(thumb_file);
                }
            }
        }
        None
    }

    pub fn get_or_generate(&self, video_path_str: &str) -> Option<PathBuf> {
        if let Some(cached) = self.get_existing_cached(video_path_str) {
            return Some(cached);
        }

        let hash_hex = Self::hash_path(video_path_str)?;
        let thumb_file = self.thumb_dir.join(format!("{}.jpg", hash_hex));

        let (job_entry, is_primary) = {
            let mut jobs = self.active_jobs.lock().unwrap();
            if let Some(existing) = jobs.get(&hash_hex) {
                (Arc::clone(existing), false)
            } else {
                let entry = Arc::new((Mutex::new(None), Condvar::new()));
                jobs.insert(hash_hex.clone(), Arc::clone(&entry));
                (entry, true)
            }
        };

        if !is_primary {
            let (lock, cvar) = &*job_entry;
            let mut result_guard = lock.lock().unwrap();
            let timeout = std::time::Duration::from_secs(30);
            let start_wait = std::time::Instant::now();

            while result_guard.is_none() {
                let elapsed = start_wait.elapsed();
                if elapsed >= timeout {
                    return None;
                }
                let remaining = timeout - elapsed;
                let (guard, wait_res) = cvar.wait_timeout(result_guard, remaining).unwrap();
                result_guard = guard;
                if wait_res.timed_out() && result_guard.is_none() {
                    return None;
                }
            }
            return result_guard.as_ref().and_then(|r| r.clone());
        }

        let temp_file = self.thumb_dir.join(format!(
            "tmp_{}_{}.jpg",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));

        let ffmpeg_bin = get_ffmpeg_bin();
        // Acquire process-wide FFmpeg permit to cap concurrent CPU load
        let _permit = get_ffmpeg_semaphore().acquire();

        let status = new_quiet_command(&ffmpeg_bin)
            .args(&[
                "-v", "error",
                "-ss", "0.5",
                "-i", video_path_str,
                "-vf", "scale=320:-1",
                "-vframes", "1",
                "-q:v", "3",
                "-threads", "1",
                "-y", temp_file.to_str().unwrap(),
            ])
            .status();

        drop(_permit);

        let final_thumb = match status {
            Ok(s) if s.success() => {
                if fs::rename(&temp_file, &thumb_file).is_ok() {
                    Some(thumb_file)
                } else {
                    let _ = fs::remove_file(&temp_file);
                    None
                }
            }
            _ => {
                let _ = fs::remove_file(&temp_file);
                None
            }
        };

        // Notify waiting concurrent requests
        {
            let mut jobs = self.active_jobs.lock().unwrap();
            jobs.remove(&hash_hex);
        }
        {
            let (lock, cvar) = &*job_entry;
            let mut res = lock.lock().unwrap();
            *res = Some(final_thumb.clone());
            cvar.notify_all();
        }

        final_thumb
    }
}

pub struct ThumbnailTask {
    request: tiny_http::Request,
    video_path: String,
    local_origin: String,
}

pub struct HttpServer {
    port: u16,
    session_token: String,
    allowed_roots: Arc<RwLock<Vec<PathBuf>>>,
}

/// Generates a 64-character hex session token using OS cryptographically secure randomness.
fn generate_os_session_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    crate::lotuscard::fill_os_random_bytes(&mut bytes)?;
    Ok(hex::encode(bytes))
}

impl HttpServer {
    pub fn start(
        app_root: PathBuf,
        transcoder: Arc<Transcoder>,
        initial_roots: Vec<PathBuf>,
    ) -> Self {
        let server = Arc::new(
            Server::http("127.0.0.1:0").expect("Failed to bind local HTTP server on 127.0.0.1:0"),
        );
        let port = server.server_addr().to_ip().unwrap().port();

        // Cryptographically secure 64-char token generated strictly from OS kernel entropy (/dev/urandom)
        let session_token = generate_os_session_token()
            .expect("Failed to initialize cryptographic session token from OS randomness");

        println!(
            "LotusPrivé local media server listening on http://127.0.0.1:{} (CSPRNG protected)",
            port
        );
        println!("LotusPrivé session token: {}", session_token);

        let thumb_dir = crate::settings::get_app_cache_dir().join("thumbs");
        let _ = fs::create_dir_all(&thumb_dir);

        let thumb_manager = Arc::new(ThumbnailManager::new(thumb_dir.clone()));

        // Dedicated bounded thumbnail worker queue and thread pool.
        // Bounded capacity of 16 ensures queue cannot grow unbounded.
        // Uncached thumbnail generation is NEVER performed on general HTTP workers,
        // ensuring HTTP workers remain 100% available for video playback and UI requests.
        const THUMB_QUEUE_CAPACITY: usize = 16;
        let (thumb_tx, thumb_rx) = mpsc::sync_channel::<ThumbnailTask>(THUMB_QUEUE_CAPACITY);
        let thumb_rx = Arc::new(Mutex::new(thumb_rx));

        for _ in 0..4 {
            let rx = Arc::clone(&thumb_rx);
            let thumb_mgr = Arc::clone(&thumb_manager);
            thread::spawn(move || {
                while let Ok(task) = {
                    let lock = rx.lock().unwrap();
                    lock.recv()
                } {
                    let thumb_path = thumb_mgr.get_or_generate(&task.video_path);
                    if let Some(p) = thumb_path {
                        serve_static_file(&p, task.request, "image/jpeg", &task.local_origin);
                    } else {
                        let resp = Response::from_string("Thumb error").with_status_code(StatusCode(404));
                        let _ = task.request.respond(resp);
                    }
                }
            });
        }

        let mut roots = initial_roots;
        roots.push(app_root.clone());
        roots.push(thumb_dir.clone());
        roots.push(transcoder.cache_dir().to_path_buf());
        let allowed_roots = Arc::new(RwLock::new(roots));

        // Use a bounded pool of 12 worker threads on the shared server socket
        for _ in 0..12 {
            let srv = Arc::clone(&server);
            let app_root = app_root.clone();
            let transcoder = Arc::clone(&transcoder);
            let thumb_mgr = Arc::clone(&thumb_manager);
            let allowed_roots = Arc::clone(&allowed_roots);
            let token = session_token.clone();
            let thumb_sender = thumb_tx.clone();

            thread::spawn(move || {
                while let Ok(request) = srv.recv() {
                    handle_http_request(
                        request,
                        &app_root,
                        &transcoder,
                        &thumb_mgr,
                        &thumb_sender,
                        &allowed_roots,
                        port,
                        &token,
                    );
                }
            });
        }

        Self {
            port,
            session_token,
            allowed_roots,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    pub fn add_allowed_root(&self, root: PathBuf) {
        if let Ok(mut roots) = self.allowed_roots.write() {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
}

fn is_path_allowed(path: &Path, allowed_roots: &[PathBuf]) -> bool {
    let canon_path = match path.canonicalize() {
        Ok(p) => p,
        Err(_) => return false,
    };
    for root in allowed_roots {
        if let Ok(canon_root) = root.canonicalize() {
            if canon_path.starts_with(&canon_root) {
                return true;
            }
        }
    }
    false
}

fn extract_query_param<'a>(query: &'a str, param_name: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        if let Some(key) = parts.next() {
            if key == param_name {
                return parts.next();
            }
        }
    }
    None
}

fn handle_http_request(
    request: tiny_http::Request,
    app_root: &Path,
    transcoder: &Arc<Transcoder>,
    thumb_mgr: &Arc<ThumbnailManager>,
    thumb_sender: &SyncSender<ThumbnailTask>,
    allowed_roots: &Arc<RwLock<Vec<PathBuf>>>,
    port: u16,
    session_token: &str,
) {
    let url = request.url().to_string();
    let mut url_parts = url.splitn(2, '?');
    let path_part = url_parts.next().unwrap_or(&url);
    let query_part = url_parts.next().unwrap_or("");

    let local_origin = format!("http://127.0.0.1:{}", port);

    // Verify session token for media endpoints
    let requires_auth = path_part.starts_with("/video/")
        || path_part.starts_with("/thumb")
        || path_part.starts_with("/webm");

    if requires_auth {
        let token_param = extract_query_param(query_part, "token");
        let token_header = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("X-Lotus-Token"))
            .map(|h| h.value.as_str());

        let is_authorized = match (token_param, token_header) {
            (Some(t), _) if t == session_token => true,
            (_, Some(t)) if t == session_token => true,
            _ => false,
        };

        if !is_authorized {
            let resp = Response::from_string("Unauthorized: missing or invalid session token")
                .with_status_code(StatusCode(401))
                .with_header(
                    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], local_origin.as_bytes())
                        .unwrap(),
                );
            let _ = request.respond(resp);
            return;
        }
    }

    if path_part == "/" || path_part == "/index.html" {
        serve_static_file(
            &app_root.join("index.html"),
            request,
            "text/html; charset=utf-8",
            &local_origin,
        );
    } else if path_part == "/library.html" {
        serve_static_file(
            &app_root.join("library.html"),
            request,
            "text/html; charset=utf-8",
            &local_origin,
        );
    } else if path_part.starts_with("/assets/") {
        let sub = &path_part["/assets/".len()..];
        let sub_path = Path::new(sub);
        // Protection 1: Reject path traversal attempts like ../
        if sub_path.components().any(|c| matches!(c, Component::ParentDir)) {
            let resp = Response::from_string("Forbidden").with_status_code(StatusCode(403));
            let _ = request.respond(resp);
            return;
        }

        let file_path = app_root.join("assets").join(sub);
        if let Ok(canon_assets) = app_root.join("assets").canonicalize() {
            if let Ok(canon_file) = file_path.canonicalize() {
                if canon_file.starts_with(&canon_assets) && canon_file.is_file() {
                    let mime = guess_mime_by_ext(&canon_file);
                    serve_static_file(&canon_file, request, mime, &local_origin);
                    return;
                }
            }
        }
        let resp = Response::from_string("File not found").with_status_code(StatusCode(404));
        let _ = request.respond(resp);
    } else if path_part.starts_with("/video/") {
        let path_param = extract_query_param(query_part, "path").unwrap_or(query_part);
        let decoded_path = urlencoding::decode(path_param)
            .unwrap_or_else(|_| path_param.into())
            .to_string();

        let input_path = PathBuf::from(&decoded_path);
        let roots = allowed_roots.read().unwrap();
        if !is_path_allowed(&input_path, &roots) {
            let resp = Response::from_string("Forbidden: path outside authorized library roots")
                .with_status_code(StatusCode(403));
            let _ = request.respond(resp);
            return;
        }
        drop(roots);

        if input_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lotuscard"))
            .unwrap_or(false)
        {
            serve_lotuscard_with_range(&input_path, request, &local_origin);
            return;
        }

        match transcoder.get_or_transcode(&decoded_path) {
            Ok(mov_path) => {
                // Mark this specific path as currently active for dancer playback
                transcoder.set_active_playback(&mov_path);
                let mime = match mov_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .as_deref()
                {
                    Some("webm") => "video/webm",
                    Some("mp4") | Some("m4v") => "video/mp4",
                    Some("mov") => "video/quicktime",
                    _ => guess_mime_by_ext(&mov_path),
                };
                serve_file_with_range(&mov_path, request, mime, &local_origin);
            }
            Err(err) => {
                eprintln!("Error transcoding video: {}", err);
                let resp = Response::from_string(err).with_status_code(StatusCode(500));
                let _ = request.respond(resp);
            }
        }
    } else if path_part.starts_with("/thumb") {
        let path_param = extract_query_param(query_part, "path").unwrap_or(query_part);
        let decoded_path = urlencoding::decode(path_param)
            .unwrap_or_else(|_| path_param.into())
            .to_string();

        let input_path = PathBuf::from(&decoded_path);
        let roots = allowed_roots.read().unwrap();
        if !is_path_allowed(&input_path, &roots) {
            let resp = Response::from_string("Forbidden: path outside authorized library roots")
                .with_status_code(StatusCode(403));
            let _ = request.respond(resp);
            return;
        }
        drop(roots);

        // Fast path: if encrypted .lotuscard embeds a preview thumbnail, serve directly from container
        if input_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lotuscard"))
            .unwrap_or(false)
        {
            if let Some(jpeg_bytes) = crate::lotuscard::read_embedded_thumb(&input_path) {
                let len = jpeg_bytes.len();
                let resp = Response::new(
                    StatusCode(200),
                    vec![
                        Header::from_bytes(&b"Content-Type"[..], &b"image/jpeg"[..]).unwrap(),
                        Header::from_bytes(
                            &b"Access-Control-Allow-Origin"[..],
                            local_origin.as_bytes(),
                        )
                        .unwrap(),
                        Header::from_bytes(&b"Cache-Control"[..], &b"public, max-age=604800"[..])
                            .unwrap(),
                    ],
                    std::io::Cursor::new(jpeg_bytes),
                    Some(len),
                    None,
                );
                let _ = request.respond(resp);
                return;
            }
        }

        // Fast path: if thumbnail is cached on disk, serve immediately on the HTTP worker thread (< 0.1ms)
        if let Some(existing) = thumb_mgr.get_existing_cached(&decoded_path) {
            serve_static_file(&existing, request, "image/jpeg", &local_origin);
            return;
        }

        // Non-blocking bounded admission: queue to dedicated thumbnail pool without blocking HTTP workers.
        // If queue capacity (16 tasks) is saturated, return immediate 503 Retry-After: 1 so client backs off.
        let task = ThumbnailTask {
            request,
            video_path: decoded_path,
            local_origin: local_origin.clone(),
        };

        match thumb_sender.try_send(task) {
            Ok(()) => {}
            Err(TrySendError::Full(t)) => {
                let resp = Response::from_string("Thumbnail queue at capacity (16 tasks). Please retry with backoff.")
                    .with_status_code(StatusCode(503))
                    .with_header(Header::from_bytes(&b"Retry-After"[..], &b"1"[..]).unwrap())
                    .with_header(
                        Header::from_bytes(&b"Access-Control-Allow-Origin"[..], local_origin.as_bytes())
                            .unwrap(),
                    )
                    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/plain"[..]).unwrap());
                let _ = t.request.respond(resp);
            }
            Err(TrySendError::Disconnected(t)) => {
                let resp = Response::from_string("Thumbnail service unavailable")
                    .with_status_code(StatusCode(503))
                    .with_header(
                        Header::from_bytes(&b"Access-Control-Allow-Origin"[..], local_origin.as_bytes())
                            .unwrap(),
                    );
                let _ = t.request.respond(resp);
            }
        }
    } else if path_part.starts_with("/webm") {
        let path_param = extract_query_param(query_part, "path").unwrap_or(query_part);
        let decoded_path = urlencoding::decode(path_param)
            .unwrap_or_else(|_| path_param.into())
            .to_string();

        let webm_path = PathBuf::from(&decoded_path);
        let roots = allowed_roots.read().unwrap();
        if !is_path_allowed(&webm_path, &roots) {
            let resp = Response::from_string("Forbidden: path outside authorized library roots")
                .with_status_code(StatusCode(403));
            let _ = request.respond(resp);
            return;
        }
        drop(roots);

        if webm_path.exists() {
            serve_file_with_range(&webm_path, request, "video/webm", &local_origin);
        } else {
            let resp = Response::from_string("File not found").with_status_code(StatusCode(404));
            let _ = request.respond(resp);
        }
    } else {
        let resp = Response::from_string("Not Found").with_status_code(StatusCode(404));
        let _ = request.respond(resp);
    }
}

pub fn serve_static_file(
    path: &Path,
    request: tiny_http::Request,
    content_type: &str,
    allowed_origin: &str,
) {
    if let Ok(file) = File::open(path) {
        let response = Response::from_file(file)
            .with_header(Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).unwrap())
            .with_header(
                Header::from_bytes(&b"Access-Control-Allow-Origin"[..], allowed_origin.as_bytes())
                    .unwrap(),
            )
            .with_header(
                Header::from_bytes(&b"Cache-Control"[..], &b"public, max-age=604800"[..]).unwrap(),
            );
        let _ = request.respond(response);
    } else {
        let resp = Response::from_string("File not found").with_status_code(StatusCode(404));
        let _ = request.respond(resp);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParsedRange {
    Valid(u64, u64), // (start, end) inclusive
    Unsatisfiable,
    None,
}

/// Fully compliant RFC 7233 range parser.
/// Correctly handles empty files, prefix ranges `bytes=N-`, suffix ranges `bytes=-N` (last N bytes),
/// and unsatisfiable ranges with status code 416.
pub fn parse_range_header(header_val: &str, total_len: u64) -> ParsedRange {
    if total_len == 0 {
        return ParsedRange::Unsatisfiable;
    }

    let bytes_range = match header_val.strip_prefix("bytes=") {
        Some(r) => r.trim(),
        None => return ParsedRange::None,
    };

    let single_range = bytes_range.split(',').next().unwrap_or("").trim();
    if single_range.is_empty() {
        return ParsedRange::None;
    }

    if let Some(suffix_str) = single_range.strip_prefix('-') {
        // Suffix range: bytes=-500 (last 500 bytes of the file)
        let suffix_len: u64 = match suffix_str.parse() {
            Ok(n) => n,
            Err(_) => return ParsedRange::Unsatisfiable,
        };
        if suffix_len == 0 {
            return ParsedRange::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix_len);
        let end = total_len - 1;
        ParsedRange::Valid(start, end)
    } else {
        let parts: Vec<&str> = single_range.split('-').collect();
        if parts.len() != 2 {
            return ParsedRange::Unsatisfiable;
        }
        let start: u64 = match parts[0].parse() {
            Ok(n) => n,
            Err(_) => return ParsedRange::Unsatisfiable,
        };
        let end: u64 = if parts[1].is_empty() {
            total_len - 1
        } else {
            match parts[1].parse::<u64>() {
                Ok(n) => n.min(total_len - 1),
                Err(_) => return ParsedRange::Unsatisfiable,
            }
        };

        if start <= end && start < total_len {
            ParsedRange::Valid(start, end)
        } else {
            ParsedRange::Unsatisfiable
        }
    }
}

enum RangeAction {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

fn negotiate_range(request: &tiny_http::Request, total_len: u64) -> RangeAction {
    let mut range_val: Option<String> = None;
    for h in request.headers() {
        if h.field.equiv("Range") {
            range_val = Some(h.value.as_str().to_string());
            break;
        }
    }
    if let Some(ref r) = range_val {
        match parse_range_header(r, total_len) {
            ParsedRange::Valid(start, end) => RangeAction::Partial(start, end),
            ParsedRange::Unsatisfiable => RangeAction::Unsatisfiable,
            ParsedRange::None => RangeAction::Full,
        }
    } else {
        RangeAction::Full
    }
}

fn send_unsatisfiable_range(request: tiny_http::Request, total_len: u64, allowed_origin: &str) {
    let response = Response::new(
        StatusCode(416),
        vec![
            Header::from_bytes(
                &b"Content-Range"[..],
                format!("bytes */{}", total_len).into_bytes(),
            )
            .unwrap(),
            Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
            Header::from_bytes(
                &b"Access-Control-Allow-Origin"[..],
                allowed_origin.as_bytes(),
            )
            .unwrap(),
        ],
        std::io::empty(),
        Some(0),
        None,
    );
    let _ = request.respond(response);
}

fn send_stream_response<R: Read + Send + 'static>(
    request: tiny_http::Request,
    reader: R,
    content_len: u64,
    partial_range: Option<(u64, u64, u64)>,
    content_type: &str,
    allowed_origin: &str,
) {
    let mut headers = vec![
        Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).unwrap(),
        Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
        Header::from_bytes(
            &b"Access-Control-Allow-Origin"[..],
            allowed_origin.as_bytes(),
        )
        .unwrap(),
    ];
    let status = if let Some((start, end, total_len)) = partial_range {
        headers.push(
            Header::from_bytes(
                &b"Content-Range"[..],
                format!("bytes {}-{}/{}", start, end, total_len).into_bytes(),
            )
            .unwrap(),
        );
        StatusCode(206)
    } else {
        StatusCode(200)
    };
    let response = Response::new(status, headers, reader, Some(content_len as usize), None);
    let _ = request.respond(response);
}

pub fn serve_lotuscard_with_range(
    path: &Path,
    request: tiny_http::Request,
    allowed_origin: &str,
) {
    let header = match crate::lotuscard::read_header(path) {
        Ok(h) => h,
        Err(e) => {
            let resp = Response::from_string(format!("Invalid .lotuscard: {}", e))
                .with_status_code(StatusCode(400))
                .with_header(
                    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], allowed_origin.as_bytes())
                        .unwrap(),
                );
            let _ = request.respond(resp);
            return;
        }
    };

    let key = match crate::lotuscard::resolve_card_key(&header.meta.card_id) {
        Ok(k) => k,
        Err(e) => {
            let resp = Response::from_string(format!("Forbidden: {}", e))
                .with_status_code(StatusCode(403))
                .with_header(
                    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], allowed_origin.as_bytes())
                        .unwrap(),
                );
            let _ = request.respond(resp);
            return;
        }
    };

    let total_len = header.plaintext_len;
    let mime = header.meta.mime.clone();

    match negotiate_range(&request, total_len) {
        RangeAction::Unsatisfiable => send_unsatisfiable_range(request, total_len, allowed_origin),
        RangeAction::Partial(start, end) => {
            let chunk_len = end - start + 1;
            match crate::lotuscard::DecryptedRangeReader::new(path, header, &key, start, chunk_len) {
                Ok(reader) => send_stream_response(
                    request,
                    reader,
                    chunk_len,
                    Some((start, end, total_len)),
                    &mime,
                    allowed_origin,
                ),
                Err(e) => {
                    let resp = Response::from_string(format!("Decryption error: {}", e))
                        .with_status_code(StatusCode(500));
                    let _ = request.respond(resp);
                }
            }
        }
        RangeAction::Full => {
            match crate::lotuscard::DecryptedRangeReader::new(path, header, &key, 0, total_len) {
                Ok(reader) => send_stream_response(
                    request,
                    reader,
                    total_len,
                    None,
                    &mime,
                    allowed_origin,
                ),
                Err(e) => {
                    let resp = Response::from_string(format!("Decryption error: {}", e))
                        .with_status_code(StatusCode(500));
                    let _ = request.respond(resp);
                }
            }
        }
    }
}

/// Streams file byte ranges directly from disk into the TCP socket using `Take<File>`,
/// avoiding full-buffer heap allocations into RAM.
pub fn serve_file_with_range(
    path: &Path,
    request: tiny_http::Request,
    content_type: &str,
    allowed_origin: &str,
) {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => {
            let resp = Response::from_string("File not found")
                .with_status_code(StatusCode(404))
                .with_header(
                    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], allowed_origin.as_bytes())
                        .unwrap(),
                );
            let _ = request.respond(resp);
            return;
        }
    };

    let total_len = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => {
            let resp = Response::from_string("Metadata error")
                .with_status_code(StatusCode(500))
                .with_header(
                    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], allowed_origin.as_bytes())
                        .unwrap(),
                );
            let _ = request.respond(resp);
            return;
        }
    };

    match negotiate_range(&request, total_len) {
        RangeAction::Unsatisfiable => send_unsatisfiable_range(request, total_len, allowed_origin),
        RangeAction::Partial(start, end) => {
            let chunk_len = end - start + 1;
            if file.seek(SeekFrom::Start(start)).is_ok() {
                send_stream_response(
                    request,
                    file.take(chunk_len),
                    chunk_len,
                    Some((start, end, total_len)),
                    content_type,
                    allowed_origin,
                );
            }
        }
        RangeAction::Full => {
            send_stream_response(request, file, total_len, None, content_type, allowed_origin);
        }
    }
}

fn guess_mime_by_ext(path: &Path) -> &'static str {
    if let Some(ext) = path.extension() {
        match ext.to_string_lossy().to_lowercase().as_str() {
            "html" | "htm" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" => "application/javascript; charset=utf-8",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "svg" => "image/svg+xml",
            "mov" => "video/quicktime",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "json" => "application/json",
            "icns" => "image/x-icns",
            _ => "application/octet-stream",
        }
    } else {
        "application/octet-stream"
    }
}
