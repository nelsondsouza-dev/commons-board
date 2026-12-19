//! Bearer tokens: 32 random bytes shown once, stored only as their SHA-256 (ADR-0045).

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

/// Token files are 0600 and their directories 0700.
pub const FILE_MODE: u32 = 0o600;
pub const DIR_MODE: u32 = 0o700;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A new token, 64 lowercase hex characters.
///
/// # Panics
/// Never in practice: the operating system's random source failing is not recoverable, and a
/// predictable token would be worse than stopping.
#[must_use]
pub fn mint() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random source is available");
    hex(&bytes)
}

/// A random number for the name draw.
///
/// # Panics
/// As [`mint`].
#[must_use]
pub fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the operating system's random source is available");
    u64::from_le_bytes(bytes)
}

/// What the store keeps of a token.
#[must_use]
pub fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// Create `dir` if needed and tighten it to 0700, including when it already existed with a wider
/// mode. A directory that cannot be made private is an error: a token must not be written into it.
///
/// # Errors
/// When the directory cannot be created or its mode cannot be set.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(DIR_MODE))
}

/// Write `secret` to `dir/name` atomically with mode 0600 and no wider temporary file.
///
/// # Errors
/// When the directory, temporary file, write, sync or rename fails, or the final mode is wrong.
pub fn write_secret_file(dir: &Path, name: &str, secret: &str) -> io::Result<PathBuf> {
    ensure_private_dir(dir)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&tmp)?;
    file.set_permissions(std::fs::Permissions::from_mode(FILE_MODE))?;
    file.write_all(secret.as_bytes())?;
    file.sync_all()?;
    let target = dir.join(name);
    std::fs::rename(&tmp, &target)?;
    verify_private_file(&target)?;
    Ok(target)
}

/// Refuse a token artifact whose mode is wider than 0600 or that is not a regular file.
///
/// # Errors
/// [`io::ErrorKind::PermissionDenied`] when the mode is not exactly 0600.
pub fn verify_private_file(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a token artifact must be a regular file",
        ));
    }
    if meta.permissions().mode() & 0o777 != FILE_MODE {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a token artifact must be mode 0600",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_artifacts_are_0600_in_a_0700_directory_and_replace_atomically() {
        let dir = tempfile::tempdir().expect("dir");
        let tokens = dir.path().join("tokens");
        std::fs::create_dir_all(&tokens).expect("tokens");
        std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o750)).expect("chmod");
        let path = write_secret_file(&tokens, "tycho", "first").expect("write");
        assert_eq!(
            std::fs::metadata(&tokens)
                .expect("dir mode")
                .permissions()
                .mode()
                & 0o777,
            DIR_MODE
        );
        assert_eq!(
            std::fs::metadata(&path)
                .expect("file mode")
                .permissions()
                .mode()
                & 0o777,
            FILE_MODE
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "first");
        verify_private_file(&path).expect("mode invariant");
        write_secret_file(&tokens, "tycho", "second").expect("replace");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "second");
        assert!(
            !tokens.join(".tycho.tmp").exists(),
            "the temporary file is renamed away"
        );
    }

    #[test]
    fn an_artifact_with_a_wider_mode_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("wide");
        std::fs::write(&file, "secret").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(verify_private_file(&file).is_err());
    }

    #[test]
    fn tokens_are_64_hex_chars_and_never_repeat() {
        let (a, b) = (mint(), mint());
        assert_eq!(a.len(), 64);
        assert!(a
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        assert_ne!(a, b);
        assert_ne!(random_u64(), random_u64());
    }

    #[test]
    fn the_hash_is_sha256_of_the_token() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(hash("abc"), hash("abd"));
    }
}
