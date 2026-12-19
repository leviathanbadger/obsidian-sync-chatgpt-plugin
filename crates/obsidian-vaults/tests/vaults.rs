use std::{fs, path::Path};

use obsidian_vaults::{VaultError, Vaults};

#[test]
fn requires_explicit_unique_names() {
    assert_eq!(Vaults::new(vec![]).unwrap_err(), VaultError::Empty);
    let duplicate = Vaults::new(vec!["a".into(), "a".into()]);
    assert_eq!(duplicate.unwrap_err(), VaultError::InvalidName);
}

#[test]
fn rejects_blank_names_and_paths() {
    for name in [
        "CON", "AUX.txt", "Logs.", "Logs ", "OBSIDI~1", "LPT³", "a*", "", " ", ".", "..",
        ".hidden", "/etc", "a/b", r"..\a", "C:", "a\0b", "a\nb",
    ] {
        let result = Vaults::new(vec![name.into()]);
        assert_eq!(result.unwrap_err(), VaultError::InvalidName, "{name:?}");
    }
}

#[test]
fn checks_every_configured_mount_and_ignores_other_directories() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(root.join("Example/.obsidian")).unwrap();
    fs::create_dir_all(root.join("Other")).unwrap();

    let one = Vaults::new(vec!["Example".into()]).unwrap();
    let mounted = one.mount(root).unwrap();
    assert_eq!(mounted.keys().collect::<Vec<_>>(), ["Example"]);

    for name in ["Other", "Missing"] {
        let both = Vaults::new(vec!["Example".into(), name.into()]).unwrap();
        assert_eq!(both.mount(root).unwrap_err(), VaultError::MissingMount);
    }
}
