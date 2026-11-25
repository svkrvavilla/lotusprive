use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Key, Nonce,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const LOTUSCARD_MAGIC: &[u8; 8] = b"LOTUSCRD";
pub const LOTUSCARD_VERSION: u32 = 1;
pub const DEFAULT_CHUNK_SIZE: u32 = 1_048_576; // 1 MiB plaintext per encrypted chunk
const GCM_TAG_LEN: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LotusCardMetadata {
    pub card_id: String,
    pub model_name: String,
    pub costume: String,
    pub studio: String,
    pub orig_ext: String,
    pub mime: String,
    pub issued_at: u64,
}

#[derive(Debug, Clone)]
pub struct LotusCardHeader {
    pub version: u32,
    pub chunk_size: u32,
    pub plaintext_len: u64,
    pub card_id_bytes: [u8; 16],
    pub base_nonce: [u8; 8],
    pub meta: LotusCardMetadata,
    pub thumb_offset: u64,
    pub thumb_len: u32,
    pub data_offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardLicenseRecord {
    pub card_id: String,
    pub key_hex: String,
    pub model_name: String,
    pub studio: String,
    pub issued_at: u64,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackCardResult {
    pub output_path: String,
    pub card_id: String,
    pub key_hex: String,
    pub plaintext_len: u64,
    pub chunk_count: u64,
}

/// Fills `dest` using the operating system's cryptographically secure RNG.
#[cfg(unix)]
pub fn fill_os_random_bytes(dest: &mut [u8]) -> Result<(), String> {
    let mut file = File::open("/dev/urandom")
        .map_err(|e| format!("CRITICAL: Unable to open /dev/urandom: {}", e))?;
    file.read_exact(dest)
        .map_err(|e| format!("CRITICAL: Failed reading /dev/urandom: {}", e))
}

#[cfg(target_os = "windows")]
pub fn fill_os_random_bytes(dest: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            dest.as_mut_ptr(),
            dest.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!("CRITICAL: BCryptGenRandom failed with status {}", status));
    }
    Ok(())
}

fn build_chunk_nonce(base_nonce: &[u8; 8], chunk_index: u32) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(base_nonce);
    nonce[8..12].copy_from_slice(&chunk_index.to_le_bytes());
    nonce
}

fn build_chunk_aad(card_id_bytes: &[u8; 16], chunk_index: u32) -> [u8; 20] {
    let mut aad = [0u8; 20];
    aad[..16].copy_from_slice(card_id_bytes);
    aad[16..20].copy_from_slice(&chunk_index.to_le_bytes());
    aad
}

pub fn infer_mime_for_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "webm" => "video/webm",
        "mp4" | "m4v" => "video/mp4",
        _ => "video/quicktime",
    }
}

/// Encrypts `input_video` into a seekable AES-256-GCM `.lotuscard` container and returns
/// its generated Card ID + 32-byte encryption key hex.
pub fn pack_lotuscard(
    input_video: &Path,
    output_card: &Path,
    model_name: &str,
    costume: &str,
    studio: &str,
    thumb_jpeg: Option<&[u8]>,
) -> Result<PackCardResult, String> {
    pack_lotuscard_with_chunk_size(
        input_video,
        output_card,
        model_name,
        costume,
        studio,
        thumb_jpeg,
        DEFAULT_CHUNK_SIZE,
    )
}

pub fn pack_lotuscard_with_chunk_size(
    input_video: &Path,
    output_card: &Path,
    model_name: &str,
    costume: &str,
    studio: &str,
    thumb_jpeg: Option<&[u8]>,
    chunk_size: u32,
) -> Result<PackCardResult, String> {
    if chunk_size < 1024 {
        return Err("chunk_size must be at least 1024 bytes".to_string());
    }
    let mut src = File::open(input_video)
        .map_err(|e| format!("Failed opening input video {:?}: {}", input_video, e))?;
    let plaintext_len = src
        .metadata()
        .map_err(|e| format!("Failed reading video metadata: {}", e))?
        .len();
    if plaintext_len == 0 {
        return Err("Input video file is empty".to_string());
    }

    let mut card_key = [0u8; 32];
    let mut card_id_bytes = [0u8; 16];
    let mut base_nonce = [0u8; 8];
    fill_os_random_bytes(&mut card_key)?;
    fill_os_random_bytes(&mut card_id_bytes)?;
    fill_os_random_bytes(&mut base_nonce)?;

    let card_id = hex::encode(card_id_bytes);
    let key_hex = hex::encode(card_key);

    let orig_ext = input_video
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "mov".to_string());
    let mime = infer_mime_for_ext(&orig_ext).to_string();

    let issued_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let meta = LotusCardMetadata {
        card_id: card_id.clone(),
        model_name: if model_name.trim().is_empty() {
            "Lotus Dancer".to_string()
        } else {
            model_name.trim().to_string()
        },
        costume: costume.trim().to_string(),
        studio: if studio.trim().is_empty() {
            "LotusPrivé Licensed".to_string()
        } else {
            studio.trim().to_string()
        },
        orig_ext,
        mime,
        issued_at,
    };

    let meta_bytes = serde_json::to_vec(&meta)
        .map_err(|e| format!("Failed serializing card metadata: {}", e))?;
    let thumb_bytes = thumb_jpeg.unwrap_or(&[]);

    if let Some(parent) = output_card.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let tmp_out = output_card.with_extension(format!("lotuscard.tmp.{}", std::process::id()));
    let mut out = File::create(&tmp_out)
        .map_err(|e| format!("Failed creating output card {:?}: {}", tmp_out, e))?;

    out.write_all(LOTUSCARD_MAGIC).map_err(|e| e.to_string())?;
    out.write_all(&LOTUSCARD_VERSION.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&chunk_size.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&plaintext_len.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&card_id_bytes).map_err(|e| e.to_string())?;
    out.write_all(&base_nonce).map_err(|e| e.to_string())?;
    out.write_all(&(meta_bytes.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&meta_bytes).map_err(|e| e.to_string())?;
    out.write_all(&(thumb_bytes.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
    if !thumb_bytes.is_empty() {
        out.write_all(thumb_bytes).map_err(|e| e.to_string())?;
    }

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&card_key));
    let mut plain_buf = vec![0u8; chunk_size as usize];
    let mut chunk_index: u32 = 0;

    loop {
        let mut filled = 0usize;
        while filled < plain_buf.len() {
            let n = src.read(&mut plain_buf[filled..]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }

        let nonce_bytes = build_chunk_nonce(&base_nonce, chunk_index);
        let aad_bytes = build_chunk_aad(&card_id_bytes, chunk_index);
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &plain_buf[..filled],
                    aad: &aad_bytes,
                },
            )
            .map_err(|_| "AES-256-GCM encryption failed".to_string())?;

        out.write_all(&ciphertext).map_err(|e| e.to_string())?;
        chunk_index = chunk_index
            .checked_add(1)
            .ok_or_else(|| "Video exceeds maximum chunk count".to_string())?;
    }

    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    fs::rename(&tmp_out, output_card).map_err(|e| {
        let _ = fs::remove_file(&tmp_out);
        format!("Failed finalizing output card: {}", e)
    })?;

    Ok(PackCardResult {
        output_path: output_card.to_string_lossy().to_string(),
        card_id,
        key_hex,
        plaintext_len,
        chunk_count: chunk_index as u64,
    })
}

fn read_exact_u32(f: &mut File) -> Result<u32, String> {
    let mut b = [0u8; 4];
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u32::from_le_bytes(b))
}

fn read_exact_u64(f: &mut File) -> Result<u64, String> {
    let mut b = [0u8; 8];
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u64::from_le_bytes(b))
}

/// Reads only the unencrypted container header & metadata JSON (< 0.1ms).
pub fn read_header(path: &Path) -> Result<LotusCardHeader, String> {
    let mut f = File::open(path).map_err(|e| format!("Failed opening {:?}: {}", path, e))?;
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic != LOTUSCARD_MAGIC {
        return Err("Invalid .lotuscard magic header".to_string());
    }

    let version = read_exact_u32(&mut f)?;
    if version != LOTUSCARD_VERSION {
        return Err(format!("Unsupported .lotuscard version {}", version));
    }

    let chunk_size = read_exact_u32(&mut f)?;
    if chunk_size < 1024 || chunk_size > 32 * 1024 * 1024 {
        return Err(format!("Invalid .lotuscard chunk size {}", chunk_size));
    }

    let plaintext_len = read_exact_u64(&mut f)?;
    let mut card_id_bytes = [0u8; 16];
    f.read_exact(&mut card_id_bytes).map_err(|e| e.to_string())?;
    let mut base_nonce = [0u8; 8];
    f.read_exact(&mut base_nonce).map_err(|e| e.to_string())?;

    let meta_len = read_exact_u32(&mut f)?;
    if meta_len > 1_048_576 {
        return Err("Metadata block exceeds 1 MiB".to_string());
    }
    let mut meta_buf = vec![0u8; meta_len as usize];
    f.read_exact(&mut meta_buf).map_err(|e| e.to_string())?;
    let meta: LotusCardMetadata = serde_json::from_slice(&meta_buf)
        .map_err(|e| format!("Invalid card metadata JSON: {}", e))?;

    let thumb_len = read_exact_u32(&mut f)?;
    if thumb_len > 16 * 1024 * 1024 {
        return Err("Thumbnail block exceeds 16 MiB".to_string());
    }
    let thumb_offset = f.stream_position().map_err(|e| e.to_string())?;
    let data_offset = thumb_offset + (thumb_len as u64);

    Ok(LotusCardHeader {
        version,
        chunk_size,
        plaintext_len,
        card_id_bytes,
        base_nonce,
        meta,
        thumb_offset,
        thumb_len,
        data_offset,
    })
}

pub fn read_embedded_thumb(path: &Path) -> Option<Vec<u8>> {
    let header = read_header(path).ok()?;
    if header.thumb_len == 0 {
        return None;
    }
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(header.thumb_offset)).ok()?;
    let mut buf = vec![0u8; header.thumb_len as usize];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Streaming reader that decrypts requested plaintext byte ranges on-the-fly in memory
/// (constant ~1 MiB RAM, zero unencrypted bytes written to disk).
pub struct DecryptedRangeReader {
    file: File,
    header: LotusCardHeader,
    cipher: Aes256Gcm,
    pos: u64,
    remaining: u64,
    cached_chunk_idx: Option<u32>,
    cached_plain: Vec<u8>,
}

impl DecryptedRangeReader {
    pub fn new(
        path: &Path,
        header: LotusCardHeader,
        key_bytes: &[u8; 32],
        start: u64,
        len: u64,
    ) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Failed opening {:?}: {}", path, e))?;
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key_bytes));
        Ok(Self {
            file,
            header,
            cipher,
            pos: start,
            remaining: len,
            cached_chunk_idx: None,
            cached_plain: Vec::new(),
        })
    }

    fn ensure_chunk_loaded(&mut self, chunk_idx: u32) -> io::Result<()> {
        if self.cached_chunk_idx == Some(chunk_idx) {
            return Ok(());
        }

        let chunk_sz = self.header.chunk_size as u64;
        let plain_start = (chunk_idx as u64) * chunk_sz;
        if plain_start >= self.header.plaintext_len {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Chunk past EOF"));
        }

        let expected_plain_len = (self.header.plaintext_len - plain_start).min(chunk_sz) as usize;
        let enc_len = expected_plain_len + GCM_TAG_LEN;
        let enc_stride = chunk_sz + (GCM_TAG_LEN as u64);
        let file_off = self.header.data_offset + (chunk_idx as u64) * enc_stride;

        self.file.seek(SeekFrom::Start(file_off))?;
        let mut enc_buf = vec![0u8; enc_len];
        self.file.read_exact(&mut enc_buf)?;

        let nonce_bytes = build_chunk_nonce(&self.header.base_nonce, chunk_idx);
        let aad_bytes = build_chunk_aad(&self.header.card_id_bytes, chunk_idx);

        let plain = self
            .cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &enc_buf,
                    aad: &aad_bytes,
                },
            )
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "AES-256-GCM authentication tag mismatch (invalid key or tampered card)",
                )
            })?;

        self.cached_plain = plain;
        self.cached_chunk_idx = Some(chunk_idx);
        Ok(())
    }
}

impl Read for DecryptedRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }

        let chunk_sz = self.header.chunk_size as u64;
        let chunk_idx = (self.pos / chunk_sz) as u32;
        let offset_in_chunk = (self.pos % chunk_sz) as usize;

        self.ensure_chunk_loaded(chunk_idx)?;

        if offset_in_chunk >= self.cached_plain.len() {
            return Ok(0);
        }

        let available = self.cached_plain.len() - offset_in_chunk;
        let to_copy = available.min(buf.len()).min(self.remaining as usize);
        buf[..to_copy].copy_from_slice(&self.cached_plain[offset_in_chunk..offset_in_chunk + to_copy]);

        self.pos += to_copy as u64;
        self.remaining -= to_copy as u64;
        Ok(to_copy)
    }
}

// --- License Keyring Vault ---

pub fn get_keyring_path() -> PathBuf {
    crate::settings::get_app_support_dir().join("card_keys.json")
}

pub fn load_keyring_from_path(path: &Path) -> HashMap<String, CardLicenseRecord> {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, CardLicenseRecord>>(&content) {
            return map;
        }
    }
    HashMap::new()
}

pub fn save_keyring_to_path(
    map: &HashMap<String, CardLicenseRecord>,
    path: &Path,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

pub fn register_card_license(record: CardLicenseRecord) -> Result<(), String> {
    let path = get_keyring_path();
    let mut map = load_keyring_from_path(&path);
    map.insert(record.card_id.clone(), record);
    save_keyring_to_path(&map, &path)
}

pub fn set_card_revoked(card_id: &str, revoked: bool) -> Result<Vec<CardLicenseRecord>, String> {
    let path = get_keyring_path();
    let mut map = load_keyring_from_path(&path);
    if let Some(rec) = map.get_mut(card_id) {
        rec.revoked = revoked;
        save_keyring_to_path(&map, &path)?;
        Ok(list_key_records())
    } else {
        Err(format!("No license record found for card {}", card_id))
    }
}

pub fn list_key_records() -> Vec<CardLicenseRecord> {
    let mut items: Vec<CardLicenseRecord> = load_keyring_from_path(&get_keyring_path())
        .into_values()
        .collect();
    items.sort_by(|a, b| b.issued_at.cmp(&a.issued_at));
    items
}

pub fn resolve_card_key(card_id: &str) -> Result<[u8; 32], String> {
    resolve_card_key_from_path(card_id, &get_keyring_path())
}

pub fn resolve_card_key_from_path(card_id: &str, keyring_path: &Path) -> Result<[u8; 32], String> {
    let map = load_keyring_from_path(keyring_path);
    let rec = map
        .get(card_id)
        .ok_or_else(|| format!("No license key installed for card {}", card_id))?;
    if rec.revoked {
        return Err(format!("License for card {} has been revoked", card_id));
    }
    let decoded = hex::decode(rec.key_hex.trim())
        .map_err(|e| format!("Invalid hex key stored for card {}: {}", card_id, e))?;
    if decoded.len() != 32 {
        return Err("Card key must be 32 bytes (64 hex characters)".to_string());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(key)
}
