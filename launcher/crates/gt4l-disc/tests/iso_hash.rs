//! The ISO reader's directory listing and streaming SHA-256 (TASK-177: the LAN identity hashes `GT4.VOL` and the IOP
//! modules). Synthetic images only.

use gt4l_disc::elf::sha256_hex;
use gt4l_disc::iso::Iso;
use gt4l_disc::testing::build_iso;

fn image(files: &[(&str, Vec<u8>)], name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("gt4l-iso-hash-{}-{name}.iso", std::process::id()));
    std::fs::write(&path, build_iso("GT4", files)).unwrap();
    path
}

#[test]
fn a_large_file_hashes_in_pieces_like_the_whole() {
    // Larger than one 1 MiB piece and not a whole number of sectors.
    let volume: Vec<u8> = (0..(3 * 1024 * 1024 + 777)).map(|i| (i * 31 % 251) as u8).collect();
    let path = image(&[("GT4.VOL;1", volume.clone()), ("IRX/PADMAN.IRX;1", b"pad".to_vec())], "large");
    let mut iso = Iso::open(&path).unwrap();
    let entry = iso.find("GT4.VOL;1").unwrap();
    assert_eq!(iso.sha256(&entry).unwrap(), sha256_hex(&volume));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_folder_lists_its_files() {
    let path = image(
        &[("IRX/PADMAN.IRX;1", b"pad".to_vec()), ("IRX/CDVDMAN.IRX;1", b"cd".to_vec()), ("SYSTEM.CNF;1", b"x".to_vec())],
        "list",
    );
    let mut iso = Iso::open(&path).unwrap();
    let mut names: Vec<String> = iso.list("IRX").unwrap().into_iter().map(|entry| entry.name).collect();
    names.sort();
    assert_eq!(names, vec!["CDVDMAN.IRX;1".to_string(), "PADMAN.IRX;1".to_string()]);
    let root: Vec<String> = iso.list("").unwrap().into_iter().map(|entry| entry.name).collect();
    assert!(root.contains(&"SYSTEM.CNF;1".to_string()) && root.contains(&"IRX".to_string()), "{root:?}");
    let pad = iso.find_path("IRX/PADMAN.IRX;1").unwrap();
    assert_eq!(iso.sha256(&pad).unwrap(), sha256_hex(b"pad"));
    assert!(iso.list("NOPE").is_err());
    let _ = std::fs::remove_file(&path);
}
