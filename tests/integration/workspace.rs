use std::path::Path;

#[test]
fn desktop_entry_points_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for app in ["ghost", "ghostctl", "ghost-watchdog"] {
        let dir = root.join("src/apps").join(app);
        assert!(dir.join("Cargo.toml").is_file(), "{app}: missing manifest");
        assert!(
            dir.join("src/main.rs").is_file(),
            "{app}: missing entry point"
        );
    }
}
