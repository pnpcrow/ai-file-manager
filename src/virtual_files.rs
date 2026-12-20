//! Names and size caps for files that arrive without a real path.
//!
//! A `FILEDESCRIPTORW` name is accepted only when it is one safe leaf.
//! The bytes themselves are written by the Windows drop path. This module
//! is the check both the drop and the tests share, on every platform.

/// Largest virtual file this app will write. One item over the cap fails
/// alone; the rest of the drop still lands.
pub const MAX_VIRTUAL_BYTES: u64 = 32 * 1024 * 1024;

/// One safe leaf from a descriptor name. Separators, `..`, a drive, and a
/// reserved device name are refused. The caller does not join a refused name.
pub fn safe_leaf(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("empty name".into());
    }
    // Only a single leaf is written. A separator, `..`, or a drive is refused
    // rather than reduced to the last component.
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err("name is not a single leaf".into());
    }
    crate::fs_safe::leaf_name(trimmed)
}

/// `true` when `written` is still inside the cap. The next byte fails the item.
pub fn within_cap(written: u64) -> bool {
    written <= MAX_VIRTUAL_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_descriptor_name_keeps_only_a_safe_leaf() {
        assert_eq!(safe_leaf("note.txt").unwrap(), "note.txt");
        assert!(safe_leaf("folder/note.txt").is_err());
        assert!(safe_leaf(r"folder\note.txt").is_err());
        assert!(safe_leaf("../note.txt").is_err());
        assert!(safe_leaf("..\\note.txt").is_err());
        assert!(safe_leaf("/etc/passwd").is_err());
        assert!(safe_leaf(r"C:\Windows\a.txt").is_err());
        assert!(safe_leaf("").is_err());
        assert!(safe_leaf("CON").is_err());
        assert!(safe_leaf("a/../../b").is_err());
    }

    #[test]
    fn a_virtual_file_over_the_cap_is_refused() {
        assert!(within_cap(MAX_VIRTUAL_BYTES));
        assert!(!within_cap(MAX_VIRTUAL_BYTES + 1));
    }
}
