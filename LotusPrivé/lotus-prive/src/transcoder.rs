use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

pub fn resolve_binary(name: &str) -> String {
    let bin_name = if cfg!(target_os = "windows") && !name.ends_with(".exe") {
        format!("{}.exe", name)
    } else {
        name.to_string()
    };

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let candidates = [
                exe_dir.join(&bin_name),
                exe_dir.join("bin").join(&bin_name),
                exe_dir.join("resources").join(&bin_name),
                exe_dir.join("resources").join("bin").join(&bin_name),
            ];
            for c in candidates {
                if c.is_file() {
                    return c.to_string_lossy().to_string();
                }
            }
            if let Some(contents_dir) = exe_dir.parent() {
                let res_candidates = [
                    contents_dir.join("Resources").join(&bin_name),
                    contents_dir.join("Resources").join("bin").join(&bin_name),
                ];
                for c in res_candidates {
                    if c.is_file() {
                        return c.to_string_lossy().to_string();
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            let p = Path::new(dir).join(&bin_name);
            if p.is_file() {
                return p.to_string_lossy().to_string();
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
            let winget = PathBuf::from(local_appdata)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join(&bin_name);
            if winget.is_file() {
                return winget.to_string_lossy().to_string();
            }
        }
        for fixed in ["C:\\ffmpeg\\bin", "C:\\ProgramData\\chocolatey\\bin"] {
            let p = Path::new(fixed).join(&bin_name);
            if p.is_file() {
                return p.to_string_lossy().to_string();
            }
        }
    }

    bin_name
}

pub fn get_ffmpeg_bin() -> String {
    resolve_binary("ffmpeg")
}

pub fn get_ffprobe_bin() -> String {
    resolve_binary("ffprobe")
}

pub fn new_quiet_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub struct Semaphore {
    permits: Mutex<usize>,
    cvar: Condvar,
}

impl Semaphore {
    pub fn new(permits: usize) -> Self {
        Self {
            permits: Mutex::new(permits),
            cvar: Condvar::new(),
        }
    }

    pub fn acquire(&self) -> SemaphoreGuard<'_> {
        let mut p = self.permits.lock().unwrap();
        while *p == 0 {
            p = self.cvar.wait(p).unwrap();
        }
        *p -= 1;
        SemaphoreGuard { sem: self }
    }
}

pub struct SemaphoreGuard<'a> {
    sem: &'a Semaphore,
}

impl<'a> Drop for SemaphoreGuard<'a> {
    fn drop(&mut self) {
        let mut p = self.sem.permits.lock().unwrap();
        *p += 1;
        self.sem.cvar.notify_one();
    }
}

static FFMPEG_SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

/// Process-wide semaphore capping concurrent FFmpeg processes to 2.
/// Prevents CPU/RAM thrashing when loading large libraries or concurrent video requests.
pub fn get_ffmpeg_semaphore() -> &'static Semaphore {
    FFMPEG_SEMAPHORE.get_or_init(|| Semaphore::new(2))
}

pub type JobEntry = Arc<(Mutex<Option<Result<PathBuf, String>>>, Condvar)>;

pub struct Transcoder {
    cache_dir: PathBuf,
    active_jobs: Arc<Mutex<HashMap<String, JobEntry>>>,
    active_playback: Arc<Mutex<HashSet<PathBuf>>>,
}

impl Transcoder {
    pub fn new() -> Self {
        let cache_dir = crate::settings::get_app_cache_dir().join("videos");

        let _ = fs::create_dir_all(&cache_dir);

        let transcoder = Self {
            cache_dir,
            active_jobs: Arc::new(Mutex::new(HashMap::new())),
            active_playback: Arc::new(Mutex::new(HashSet::new())),
        };

        // Clean stale files on startup
        transcoder.clean_old_cache(None);
        transcoder
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Tracks active video playback specifically for the desktop dancer player.
    /// Precaching does NOT call this, guaranteeing true playback ownership.
    pub fn set_active_playback(&self, path: &Path) {
        if let Ok(mut set) = self.active_playback.lock() {
            set.clear();
            set.insert(path.to_path_buf());
        }
    }

    /// Enforces cache policy: max 30 files, max 150 MB total (~100 hardware HEVC models).
    /// Partitions into protected and evictable files so active playback, in-flight jobs,
    /// and recent files (< 3 min) are strictly preserved with mathematically exact accounting.
    pub fn clean_old_cache(&self, protected: Option<&Path>) {
        let max_files = 30;
        let max_bytes: u64 = 150 * 1024 * 1024; // 150 MB max

        let active_playback_paths: HashSet<PathBuf> = {
            self.active_playback
                .lock()
                .map(|set| set.clone())
                .unwrap_or_default()
        };
        let active_keys: Vec<String> = {
            self.active_jobs
                .lock()
                .map(|jobs| jobs.keys().cloned().collect())
                .unwrap_or_default()
        };

        if let Ok(entries) = fs::read_dir(&self.cache_dir) {
            let mut protected_files: Vec<(PathBuf, u64)> = Vec::new();
            let mut evictable_files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();

            for entry in entries.flatten() {
                let p = entry.path();
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                // Delete orphaned tmp files older than 10 minutes (do not delete active jobs)
                if name.starts_with("tmp_") {
                    if let Ok(meta) = p.metadata() {
                        if let Ok(mtime) = meta.modified() {
                            if let Ok(elapsed) = mtime.elapsed() {
                                if elapsed.as_secs() > 600 {
                                    let _ = fs::remove_file(&p);
                                }
                            }
                        }
                    }
                    continue;
                }
                if p.extension().map(|e| e == "mov").unwrap_or(false) {
                    if let Ok(meta) = p.metadata() {
                        let sz = meta.len();
                        let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);

                        let is_protected = {
                            if let Some(prot) = protected {
                                if &p == prot {
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } || active_playback_paths.contains(&p)
                          || active_keys.iter().any(|k| k == p.to_string_lossy().as_ref())
                          || mtime.elapsed().map(|d| d.as_secs() < 180).unwrap_or(false);

                        if is_protected {
                            protected_files.push((p, sz));
                        } else {
                            evictable_files.push((p, sz, mtime));
                        }
                    }
                }
            }

            let mut total_size: u64 = protected_files.iter().map(|f| f.1).sum::<u64>()
                + evictable_files.iter().map(|f| f.1).sum::<u64>();
            let mut total_files = protected_files.len() + evictable_files.len();

            // Sort evictable oldest first
            evictable_files.sort_by_key(|f| f.2);

            while (total_files > max_files || total_size > max_bytes) && !evictable_files.is_empty() {
                let (old_file, sz, _) = evictable_files.remove(0);
                let _ = fs::remove_file(&old_file);
                total_size = total_size.saturating_sub(sz);
                total_files = total_files.saturating_sub(1);
            }
        }
    }

    pub fn get_cache_path_for(&self, input_path: &Path) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(input_path.to_string_lossy().as_bytes());

        if let Ok(meta) = input_path.metadata() {
            hasher.update(&meta.len().to_le_bytes());
            if let Ok(mtime) = meta.modified() {
                if let Ok(duration) = mtime.duration_since(std::time::UNIX_EPOCH) {
                    hasher.update(&duration.as_secs().to_le_bytes());
                }
            }
        }

        let hash_hex = hex::encode(hasher.finalize());
        let ext = if cfg!(target_os = "macos") { "mov" } else { "webm" };
        self.cache_dir.join(format!("{}.{}", hash_hex, ext))
    }

    pub fn get_or_transcode(&self, input_path_str: &str) -> Result<PathBuf, String> {
        let input_path = Path::new(input_path_str);
        if !input_path.exists() {
            return Err(format!("File does not exist: {}", input_path_str));
        }

        // Return natively playable containers directly without transcoding
        if let Some(ext) = input_path.extension() {
            let ext_lower = ext.to_string_lossy().to_lowercase();
            let is_native = if cfg!(target_os = "macos") {
                ext_lower == "mov" || ext_lower == "mp4" || ext_lower == "m4v"
            } else {
                ext_lower == "webm" || ext_lower == "mp4" || ext_lower == "m4v" || ext_lower == "mov"
            };
            if is_native {
                return Ok(input_path.to_path_buf());
            }
        }

        let cache_file = self.get_cache_path_for(input_path);
        if cache_file.exists() {
            if let Ok(meta) = cache_file.metadata() {
                if meta.len() > 1000 {
                    return Ok(cache_file);
                }
            }
        }

        let cache_key = cache_file.to_string_lossy().to_string();

        // Lock to coordinate concurrent requests: single primary transcode, shared result handle
        let (job_entry, is_primary) = {
            let mut jobs = self.active_jobs.lock().unwrap();
            if let Some(existing) = jobs.get(&cache_key) {
                (Arc::clone(existing), false)
            } else {
                let entry = Arc::new((Mutex::new(None), Condvar::new()));
                jobs.insert(cache_key.clone(), Arc::clone(&entry));
                (entry, true)
            }
        };

        if !is_primary {
            let (lock, cvar) = &*job_entry;
            let mut result_guard = lock.lock().unwrap();
            let timeout = std::time::Duration::from_secs(45);
            let start_wait = std::time::Instant::now();

            while result_guard.is_none() {
                let elapsed = start_wait.elapsed();
                if elapsed >= timeout {
                    return Err(format!("Timed out waiting for concurrent transcode of {}", input_path_str));
                }
                let remaining = timeout - elapsed;
                let (guard, wait_res) = cvar.wait_timeout(result_guard, remaining).unwrap();
                result_guard = guard;
                if wait_res.timed_out() && result_guard.is_none() {
                    return Err(format!("Timed out waiting for concurrent transcode of {}", input_path_str));
                }
            }

            return result_guard.as_ref().unwrap().clone();
        }

        let temp_ext = if cfg!(target_os = "macos") { "mov" } else { "webm" };
        let temp_file = self.cache_dir.join(format!(
            "tmp_{}_{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            temp_ext
        ));

        println!(
            "Transcoding video for desktop playback: {} -> {:?}",
            input_path_str, cache_file
        );

        let ffmpeg_bin = get_ffmpeg_bin();
        // Acquire process-wide FFmpeg permit to cap concurrent FFmpeg processes
        let _permit = get_ffmpeg_semaphore().acquire();

        #[cfg(target_os = "macos")]
        let final_status = {
            let hw_status = new_quiet_command(&ffmpeg_bin)
                .args(&[
                    "-y",
                    "-v",
                    "error",
                    "-i",
                    input_path_str,
                    "-c:v",
                    "hevc_videotoolbox",
                    "-alpha_quality",
                    "0.75",
                    "-pix_fmt",
                    "bgra",
                    "-tag:v",
                    "hvc1",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "192k",
                    temp_file.to_str().unwrap(),
                ])
                .status();

            match hw_status {
                Ok(s) if s.success() => Ok(s),
                _ => {
                    // Fallback: Hardware VideoToolbox ProRes (never use software prores_ks)
                    let _ = fs::remove_file(&temp_file);
                    new_quiet_command(&ffmpeg_bin)
                        .args(&[
                            "-y",
                            "-v",
                            "error",
                            "-i",
                            input_path_str,
                            "-c:v",
                            "prores_videotoolbox",
                            "-profile:v",
                            "4",
                            "-pix_fmt",
                            "ayuv64le",
                            "-c:a",
                            "aac",
                            "-b:a",
                            "192k",
                            temp_file.to_str().unwrap(),
                        ])
                        .status()
                }
            }
        };

        #[cfg(not(target_os = "macos"))]
        let final_status = new_quiet_command(&ffmpeg_bin)
            .args(&[
                "-y",
                "-v",
                "error",
                "-i",
                input_path_str,
                "-c:v",
                "libvpx-vp9",
                "-pix_fmt",
                "yuva420p",
                "-b:v",
                "2M",
                "-deadline",
                "realtime",
                "-cpu-used",
                "4",
                "-c:a",
                "libopus",
                temp_file.to_str().unwrap(),
            ])
            .status();

        // Release semaphore permit as FFmpeg has finished
        drop(_permit);

        let final_result = match final_status {
            Ok(s) if s.success() => {
                if let Err(e) = fs::rename(&temp_file, &cache_file) {
                    let _ = fs::remove_file(&temp_file);
                    Err(format!("Failed to finalize cache file: {}", e))
                } else {
                    // Enforce cache cap while explicitly protecting the newly generated cache_file!
                    self.clean_old_cache(Some(&cache_file));
                    Ok(cache_file.clone())
                }
            }
            Ok(s) => {
                let _ = fs::remove_file(&temp_file);
                Err(format!("Hardware transcode failed with status: {}", s))
            }
            Err(e) => {
                let _ = fs::remove_file(&temp_file);
                Err(format!("Failed to execute hardware transcode: {}", e))
            }
        };

        // Notify all waiting concurrent requests and clean active_jobs
        {
            let mut jobs = self.active_jobs.lock().unwrap();
            jobs.remove(&cache_key);
        }
        {
            let (lock, cvar) = &*job_entry;
            let mut res = lock.lock().unwrap();
            *res = Some(final_result.clone());
            cvar.notify_all();
        }

        final_result
    }

    pub fn start_background_precache(self: &Arc<Self>, video_paths: Vec<String>) {
        let transcoder = Arc::clone(self);
        thread::spawn(move || {
            for path in video_paths {
                let _ = transcoder.get_or_transcode(&path);
                thread::sleep(std::time::Duration::from_millis(50));
            }
        });
    }
}
