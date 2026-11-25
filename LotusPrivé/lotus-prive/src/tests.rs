#[cfg(test)]
mod tests {
    use crate::server::{parse_range_header, serve_file_with_range, ParsedRange};
    use crate::settings::{
        atomic_write_settings_to_path, load_settings_from_path, Settings, SettingsWriter,
    };
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn test_empty_file_parser() {
        // Range on 0-byte file must return Unsatisfiable (HTTP 416 Content-Range: bytes */0)
        assert!(matches!(parse_range_header("bytes=0-10", 0), ParsedRange::Unsatisfiable));
    }

    #[test]
    fn test_prefix_range() {
        match parse_range_header("bytes=100-", 500) {
            ParsedRange::Valid(s, e) => {
                assert_eq!(s, 100);
                assert_eq!(e, 499);
            }
            _ => panic!("Expected valid prefix range"),
        }
    }

    #[test]
    fn test_suffix_range() {
        match parse_range_header("bytes=-100", 500) {
            ParsedRange::Valid(s, e) => {
                assert_eq!(s, 400);
                assert_eq!(e, 499);
            }
            _ => panic!("Expected valid suffix range"),
        }
    }

    #[test]
    fn test_bounded_range() {
        match parse_range_header("bytes=50-150", 500) {
            ParsedRange::Valid(s, e) => {
                assert_eq!(s, 50);
                assert_eq!(e, 150);
            }
            _ => panic!("Expected valid bounded range"),
        }
    }

    #[test]
    fn test_unsatisfiable_range() {
        assert!(matches!(parse_range_header("bytes=600-700", 500), ParsedRange::Unsatisfiable));
        assert!(matches!(parse_range_header("bytes=300-100", 500), ParsedRange::Unsatisfiable));
    }

    #[test]
    fn test_empty_file_http_responses() {
        let server = match tiny_http::Server::http("127.0.0.1:0") {
            Ok(s) => s,
            Err(e) => {
                println!("SKIPPED: test_empty_file_http_responses (local socket bind restricted by sandbox: {})", e);
                return;
            }
        };

        let temp_empty = std::env::temp_dir().join(format!(
            "empty_test_{}_{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::write(&temp_empty, b"");

        let port = server.server_addr().to_ip().unwrap().port();
        let path_clone1 = temp_empty.clone();
        let server_arc = std::sync::Arc::new(server);
        let s1 = Arc::clone(&server_arc);

        std::thread::spawn(move || {
            // First request: with Range
            if let Ok(req) = s1.recv() {
                serve_file_with_range(&path_clone1, req, "video/quicktime", "http://127.0.0.1");
            }
            // Second request: without Range
            if let Ok(req) = s1.recv() {
                serve_file_with_range(&path_clone1, req, "video/quicktime", "http://127.0.0.1");
            }
        });

        // 1. Request with Range on empty file -> MUST return HTTP 416 Range Not Satisfiable
        match TcpStream::connect(format!("127.0.0.1:{}", port)) {
            Ok(mut stream) => {
                let req = b"GET /file HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=0-10\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(req);
                let mut res = String::new();
                let _ = stream.read_to_string(&mut res);
                assert!(
                    res.contains("416 Range Not Satisfiable"),
                    "Expected 416 on empty file with Range, got:\n{}",
                    res
                );
                assert!(
                    res.contains("Content-Range: bytes */0"),
                    "Expected Content-Range: bytes */0, got:\n{}",
                    res
                );
            }
            Err(e) => {
                println!("SKIPPED: test_empty_file_http_responses (TCP connect restricted by sandbox: {})", e);
                let _ = fs::remove_file(&temp_empty);
                return;
            }
        }

        // 2. Request WITHOUT Range on empty file -> MUST return HTTP 200 OK
        match TcpStream::connect(format!("127.0.0.1:{}", port)) {
            Ok(mut stream) => {
                let req = b"GET /file HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(req);
                let mut res = String::new();
                let _ = stream.read_to_string(&mut res);
                assert!(
                    res.contains("200 OK"),
                    "Expected 200 OK on empty file without Range, got:\n{}",
                    res
                );
                println!("PASSED: test_empty_file_http_responses (Socket verified 416 and 200)");
            }
            Err(e) => {
                println!("SKIPPED: test_empty_file_http_responses (TCP connect restricted by sandbox: {})", e);
            }
        }

        let _ = fs::remove_file(&temp_empty);
    }

    #[test]
    fn test_real_settings_writer_lifecycle_and_shutdown_flush() {
        let test_dir = std::env::temp_dir().join(format!(
            "lotus_writer_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&test_dir);
        let test_file = test_dir.join("live_settings.json");

        // Instantiate a real SettingsWriter actor with background thread and debouncing
        let writer = SettingsWriter::new(test_file.clone());

        let mut initial = Settings::default();
        initial.scale = 1.0;

        // Fire rapid burst of updates across multiple threads
        let mut handles = Vec::new();
        for i in 1..=8 {
            let w = Arc::clone(&writer);
            let mut s = initial.clone();
            s.scale = 1.0 + (i as f64) * 0.05;
            let handle = std::thread::spawn(move || {
                for _ in 0..5 {
                    w.save_async(s.clone());
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            });
            handles.push(handle);
        }

        for h in handles {
            let _ = h.join();
        }

        // Now post a definitive final snapshot and immediately call shutdown()
        let mut final_snapshot = initial.clone();
        final_snapshot.scale = 2.45;
        final_snapshot.opacity = 0.85;
        final_snapshot.floor_snap = false;
        final_snapshot.folder_path = "/tmp/lotus_test_models".to_string();

        writer.save_async(final_snapshot.clone());

        // Immediate shutdown flush: must guarantee final snapshot is written before returning
        let flush_res = writer.shutdown();
        assert!(flush_res.is_ok(), "Shutdown flush must succeed without error");

        // Verify the exact final snapshot was persisted to disk
        let on_disk = load_settings_from_path(&test_file).expect("File must exist and be valid JSON");
        assert_eq!(on_disk, final_snapshot, "Final snapshot must match exactly");

        let _ = fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn test_settings_write_failure_propagation() {
        // Point to an invalid read-only / non-directory path that will fail
        let invalid_path = PathBuf::from("/dev/null/impossible_directory_name/settings.json");
        let writer = SettingsWriter::new(invalid_path);

        writer.save_async(Settings::default());

        // Shutdown must propagate the write failure and return Err
        let res = writer.shutdown();
        assert!(res.is_err(), "Writer must propagate write failure instead of reporting clean flush");
    }

    #[test]
    fn test_isolated_settings_atomic_writes_in_temp_dir() {
        let test_dir = std::env::temp_dir().join(format!(
            "lotus_prive_atomic_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&test_dir);
        let test_settings_path = test_dir.join("isolated_settings.json");

        let mut initial = Settings::default();
        initial.folder_path = "/tmp/test_models".to_string();
        let counter = Arc::new(AtomicU32::new(0));
        let mut handles = Vec::new();

        for i in 1..=10 {
            let path_clone = test_settings_path.clone();
            let mut s = initial.clone();
            s.scale = 1.0 + (i as f64) * 0.1;
            let counter_clone = Arc::clone(&counter);

            let handle = std::thread::spawn(move || {
                for _ in 0..5 {
                    if atomic_write_settings_to_path(&s, &path_clone).is_ok() {
                        counter_clone.fetch_add(1, Ordering::Relaxed);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            });
            handles.push(handle);
        }

        for h in handles {
            let _ = h.join();
        }

        // All 50 concurrent writes must succeed without corruption
        assert_eq!(counter.load(Ordering::Relaxed), 50);

        // Verify the resulting JSON file on disk is valid and uncorrupted
        let loaded = load_settings_from_path(&test_settings_path).expect("Settings must load cleanly");
        assert!(loaded.scale >= 1.0);
        assert!(!loaded.folder_path.is_empty());

        let _ = fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn test_lotuscard_encrypt_range_decrypt_tamper_and_revoke() {
        use crate::lotuscard::{
            pack_lotuscard_with_chunk_size, read_embedded_thumb, read_header,
            resolve_card_key_from_path, save_keyring_to_path, CardLicenseRecord,
            DecryptedRangeReader,
        };
        use std::collections::HashMap;

        let test_dir = std::env::temp_dir().join(format!(
            "lotuscard_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&test_dir);

        let src_path = test_dir.join("sample_dancer.mov");
        let card_path = test_dir.join("sample_dancer.lotuscard");
        let keyring_path = test_dir.join("card_keys.json");

        // Create deterministic 10,000-byte payload spanning multiple 4096-byte chunks
        let original_bytes: Vec<u8> = (0..10_000usize).map(|i| ((i * 31 + 7) % 256) as u8).collect();
        fs::write(&src_path, &original_bytes).unwrap();
        let fake_thumb = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

        let packed = pack_lotuscard_with_chunk_size(
            &src_path,
            &card_path,
            "Luna Lin",
            "Cheongsam",
            "Taipei Studio Demo",
            Some(&fake_thumb),
            4096,
        )
        .expect("pack_lotuscard_with_chunk_size must succeed");

        assert_eq!(packed.plaintext_len, original_bytes.len() as u64);
        assert_eq!(packed.chunk_count, 3); // 4096 + 4096 + 1808

        let header = read_header(&card_path).expect("read_header must succeed");
        assert_eq!(header.meta.model_name, "Luna Lin");
        assert_eq!(header.meta.costume, "Cheongsam");
        assert_eq!(header.meta.studio, "Taipei Studio Demo");
        assert_eq!(header.meta.orig_ext, "mov");
        assert_eq!(header.meta.mime, "video/quicktime");
        assert_eq!(read_embedded_thumb(&card_path).as_deref(), Some(fake_thumb.as_slice()));

        // Register key and verify random cross-chunk byte-range read matches original exactly
        let mut keyring = HashMap::new();
        keyring.insert(
            packed.card_id.clone(),
            CardLicenseRecord {
                card_id: packed.card_id.clone(),
                key_hex: packed.key_hex.clone(),
                model_name: header.meta.model_name.clone(),
                studio: header.meta.studio.clone(),
                issued_at: header.meta.issued_at,
                revoked: false,
            },
        );
        save_keyring_to_path(&keyring, &keyring_path).unwrap();

        let resolved_key = resolve_card_key_from_path(&packed.card_id, &keyring_path)
            .expect("Active key must resolve");
        let range_start = 3500u64;
        let range_len = 5200u64; // Spans chunk 0 -> chunk 1 -> chunk 2
        let mut reader = DecryptedRangeReader::new(
            &card_path,
            header.clone(),
            &resolved_key,
            range_start,
            range_len,
        )
        .unwrap();
        let mut sliced = Vec::new();
        reader.read_to_end(&mut sliced).unwrap();
        assert_eq!(
            sliced.as_slice(),
            &original_bytes[range_start as usize..(range_start + range_len) as usize]
        );

        // Verify revocation blocks key resolution
        keyring.get_mut(&packed.card_id).unwrap().revoked = true;
        save_keyring_to_path(&keyring, &keyring_path).unwrap();
        assert!(resolve_card_key_from_path(&packed.card_id, &keyring_path).is_err());

        // Verify GCM tag rejects tampered ciphertext
        let mut raw_card = fs::read(&card_path).unwrap();
        let last_idx = raw_card.len() - 1;
        raw_card[last_idx] ^= 0x55;
        let tampered_path = test_dir.join("tampered.lotuscard");
        fs::write(&tampered_path, &raw_card).unwrap();
        let mut tamper_reader =
            DecryptedRangeReader::new(&tampered_path, header, &resolved_key, 0, 10_000).unwrap();
        let mut tamper_out = Vec::new();
        assert!(tamper_reader.read_to_end(&mut tamper_out).is_err());

        let _ = fs::remove_dir_all(&test_dir);
    }
}
