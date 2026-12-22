use super::archive::validate_zip_entries;
use super::checksum::parse_sha256_manifest;
use super::legacy::{cleanup_pair, old_backup_path, receipt, COMPLETE};
use super::release::is_newer;
use super::*;

pub(super) fn pe(tag: u8) -> Vec<u8> {
    let mut pe = vec![0u8; 65536];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 64;
    pe[64..68].copy_from_slice(b"PE\0\0");
    pe[68] = tag;
    pe
}

#[test]
fn cleanup_requires_a_completed_pair_and_valid_targets() {
    let dir = std::env::temp_dir().join(format!("dsl-update-{}", random_hex_16()));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join("launcher.exe");
    let dll = dir.join(crate::inject::DLL_NAME);
    let id = random_hex_16();
    let backup = old_backup_path(&dll, &id);
    let orphan = dir.join("changer.dll.old");
    std::fs::write(&orphan, b"legacy").unwrap();
    let pe = pe(0);
    std::fs::write(&exe, &pe).unwrap();
    std::fs::write(&backup, b"previous").unwrap();
    cleanup_pair(&exe).unwrap();
    assert!(backup.exists());
    std::fs::write(receipt(&exe), format!("{COMPLETE}{id}")).unwrap();
    assert!(cleanup_pair(&exe).is_err());
    assert_eq!(std::fs::read(&backup).unwrap(), b"previous");
    std::fs::write(&dll, &pe).unwrap();
    cleanup_pair(&exe).unwrap();
    assert!(!backup.exists());
    assert!(!receipt(&exe).exists());
    assert_eq!(std::fs::read(orphan).unwrap(), b"legacy");
    std::fs::remove_dir_all(dir).unwrap();
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[test]
fn sha256_matches_nist_vectors() {
    let h = Sha256::new();
    assert_eq!(
        hex(&h.finalize()),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    let mut h = Sha256::new();
    h.update(b"abc");
    assert_eq!(
        hex(&h.finalize()),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let mut h = Sha256::new();
    h.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
    assert_eq!(
        hex(&h.finalize()),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    // Chunked multi-block input.
    let mut h = Sha256::new();
    for _ in 0..10 {
        h.update(&[b'a'; 100]);
    }
    let mut h2 = Sha256::new();
    h2.update(&[b'a'; 1000]);
    assert_eq!(h.finalize(), h2.finalize());
}

#[test]
fn sha256_manifest_parsing() {
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let manifest =
        format!("Algorithm: SHA256\nnot-a-hash header\n{digest}  dota-skins-launcher-v1.5.0.zip\n");
    let parsed = parse_sha256_manifest(&manifest, "dota-skins-launcher-v1.5.0.zip").unwrap();
    assert_eq!(hex(&parsed), digest);
    assert!(parse_sha256_manifest("not-a-hash file.zip", "file.zip").is_none());
}

#[test]
fn release_url_validation_and_semver() {
    assert!(valid_release_download_url(
        "https://github.com/rcvv11/dota-skins-launcher/releases/download/v1.5.0/app.zip"
    ));
    assert!(!valid_release_download_url("https://evil.example/app.zip"));
    assert!(!valid_release_download_url(
        "https://github.com/rcvv11/dota-skins-launcher/releases/download/../evil.zip"
    ));
    assert!(is_newer("0.1.0", "v1.5.1"));
    assert!(!is_newer("1.2.0", "v1.2"));
    assert!(!is_newer("1.5.1", "v1.5.0"));
    assert!(is_newer("1.2.0-rc1", "1.2.0"));
    assert!(!is_newer("1.2.0", "1.2.0-rc1"));
    assert!(is_newer("1.2.0-alpha", "1.2.0-beta"));
    assert!(is_newer("1.2.0-rc.2", "1.2.0-rc.10"));
    assert!(!is_newer("1.2.0+build1", "1.2.0+build2"));
}

fn build_minimal_zip_with_names(
    lh_name_str: &str,
    cd_name_str: &str,
    ver_made_by: u16,
    ext_attr: u32,
) -> Vec<u8> {
    stored_zip(&[(lh_name_str, cd_name_str, ver_made_by, ext_attr, &[])])
}

// Local name, Central Directory name, creator, attributes and stored bytes.
fn stored_zip(entries: &[(&str, &str, u16, u32, &[u8])]) -> Vec<u8> {
    let mut zip = Vec::new();
    let mut central = Vec::new();
    for &(local, name, creator, attrs, data) in entries {
        let offset = zip.len() as u32;
        let mut common = [0; 22];
        common[0] = 20;
        common[10..14].copy_from_slice(&crate::vpk::crc32(data).to_le_bytes());
        common[14..18].copy_from_slice(&(data.len() as u32).to_le_bytes());
        common[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());

        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&common);
        zip.extend_from_slice(&(local.len() as u16).to_le_bytes());
        zip.extend_from_slice(&[0; 2]);
        zip.extend_from_slice(local.as_bytes());
        zip.extend_from_slice(data);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&creator.to_le_bytes());
        central.extend_from_slice(&common);
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&attrs.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let offset = zip.len() as u32;
    zip.extend_from_slice(&central);
    zip.extend_from_slice(b"PK\x05\x06");
    zip.extend_from_slice(&[0; 4]);
    zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    zip.extend_from_slice(&(central.len() as u32).to_le_bytes());
    zip.extend_from_slice(&offset.to_le_bytes());
    zip.extend_from_slice(&[0; 2]);
    zip
}

fn build_minimal_zip(entry_name: &str, ver_made_by: u16, ext_attr: u32) -> Vec<u8> {
    build_minimal_zip_with_names(entry_name, entry_name, ver_made_by, ext_attr)
}

#[test]
fn loopback_download_checks_the_manifest_and_extracts_both_files() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    let exe = "release/dota-skins-launcher.exe";
    let dll = "release/changer.dll";
    let zip = stored_zip(&[(exe, exe, 0, 0, &pe(3)), (dll, dll, 0, 0, &pe(4))]);
    let mut sha = Sha256::new();
    sha.update(&zip);
    let manifest = format!("{}  release.zip\n", hex(&sha.finalize()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for valid in [false, true] {
            let mut payload = zip.clone();
            if !valid {
                payload[50] ^= 1;
            }
            for (file, body) in [
                ("release.zip.sha256", manifest.as_bytes()),
                ("release.zip", &payload),
            ] {
                let (mut client, _) = listener.accept().unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(&client).lines();
                assert!(lines
                    .next()
                    .unwrap()
                    .unwrap()
                    .starts_with(&format!("GET /{file} ")));
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                client.write_all(body).unwrap();
            }
        }
    });

    let (tx, _rx) = mpsc::channel();
    let ctx = egui::Context::default();
    let zip_url = format!("{base}/release.zip");
    assert!(!valid_release_download_url(&zip_url));
    for valid in [false, true] {
        let stage = create_private_stage_dir(&std::env::temp_dir()).unwrap();
        let _dir = TempDirGuard(stage.clone());
        let result = download_and_verify(&zip_url, &format!("{zip_url}.sha256"), &stage, &tx, &ctx);
        if valid {
            let (new_exe, new_dll) = result.unwrap();
            assert_eq!(std::fs::read(new_exe).unwrap(), pe(3));
            assert_eq!(std::fs::read(new_dll).unwrap(), pe(4));
        } else {
            assert!(result.unwrap_err().contains("SHA-256"));
            assert!(!stage.join("unpacked").exists());
        }
    }
    server.join().unwrap();
}

#[test]
fn zip_validator_blocks_zip_slip_and_symlinks() {
    let dir = std::env::temp_dir().join(format!("dsl-zip-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let _guard = TempDirGuard(dir.clone());

    let ok_zip = dir.join("ok.zip");
    std::fs::write(
        &ok_zip,
        build_minimal_zip("pkg/dota-skins-launcher.exe", 0, 0),
    )
    .unwrap();
    assert!(validate_zip_entries(&ok_zip).is_ok());

    let slip_zip = dir.join("slip.zip");
    std::fs::write(&slip_zip, build_minimal_zip("../evil.exe", 0, 0)).unwrap();
    assert!(validate_zip_entries(&slip_zip).is_err());

    let sym_zip = dir.join("sym.zip");
    std::fs::write(
        &sym_zip,
        build_minimal_zip("pkg/link", 3 << 8, 0o120777 << 16),
    )
    .unwrap();
    assert!(validate_zip_entries(&sym_zip).is_err());

    // macOS/Darwin symlink (ver_made_by >> 8 == 19)
    let mac_sym = dir.join("mac_sym.zip");
    std::fs::write(
        &mac_sym,
        build_minimal_zip("pkg/link", 19 << 8, 0o120777 << 16),
    )
    .unwrap();
    assert!(validate_zip_entries(&mac_sym).is_err());

    // Local/Central filename differential
    let diff_zip = dir.join("diff.zip");
    std::fs::write(
        &diff_zip,
        build_minimal_zip_with_names("../evil.exe", "pkg/safe.exe", 0, 0),
    )
    .unwrap();
    assert!(validate_zip_entries(&diff_zip).is_err());
}
