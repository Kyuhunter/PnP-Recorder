//! Files and memory are closed to others. A program of its own, because this changes the whole process.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use pnp_recorder::{guard, pipewire::command};

#[test]
fn others_are_kept_out() {
    let folder = std::env::temp_dir().join(format!("pnp-guard-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let mode = |name: &str| fs::metadata(folder.join(name)).unwrap().permissions().mode() & 0o777;
    fs::create_dir(folder.join("old")).unwrap();
    fs::set_permissions(folder.join("old"), PermissionsExt::from_mode(0o755)).unwrap();
    guard::start();
    guard::close_folder(&folder.join("old"));
    fs::write(folder.join("ours"), "").unwrap();
    assert!(command("touch").arg(folder.join("theirs")).status().unwrap().success());
    assert_eq!((mode("old"), mode("ours"), mode("theirs")), (0o700, 0o600, 0o666 & !guard::original_umask().unwrap()));

    // Another program of the same user can't read our memory, but still what we start.
    let read = || command("sh").args(["-c", "head -c 0 /proc/$PPID/environ"]).status().unwrap().success();
    assert!(read());
    guard::hide_memory();
    assert!(!read());
    fs::remove_dir_all(&folder).unwrap();
}
