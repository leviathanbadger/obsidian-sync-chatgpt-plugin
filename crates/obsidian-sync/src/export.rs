//! Wire format shared with tools/headless/export.mjs.
use sha2::{Digest, Sha256};

/// Hash each relative path, a NUL separator and the exact exported bytes.
pub fn export_leaf(path: &str, text: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(path.as_bytes())
        .chain_update([0])
        .chain_update(text.as_bytes())
        .finalize()
        .into()
}

/// Enumeration order varies across filesystems. Sort the binary digests.
pub fn export_revision(mut leaves: Vec<[u8; 32]>) -> String {
    leaves.sort_unstable();
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(leaves.as_flattened()) {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

#[test]
fn matches_headless_framing_in_either_order() {
    let a = export_leaf("Notes/A.md", "a\r\n");
    let b = export_leaf("B.md", "hello");
    for order in [vec![a, b], vec![b, a]] {
        assert_eq!(
            export_revision(order),
            "d7e59350d46c43c25bd8f02589cd7b0ed2cbc57b0d9e044792626373b0adeacf"
        );
    }
}
