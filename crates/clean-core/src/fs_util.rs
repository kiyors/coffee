//! Bounded regular-file reading helpers shared across cleanup crates.

use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Read up to `max_bytes` from a regular file without trusting pre-read
/// `metadata.len()` alone (closes the file-growth TOCTOU and prevents OOM on
/// unexpectedly huge files). Follows symlinks so Home Manager dotfiles work.
pub fn read_file_bounded(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    // Opening a FIFO would otherwise wait for a writer before we can
    // reject it via metadata on the opened descriptor.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    read_opened_bounded(file, max_bytes)
}

/// Read up to `max_bytes` from a regular file, refusing symlinks atomically via `O_NOFOLLOW`.
pub fn read_file_bounded_nofollow(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    read_opened_bounded(file, max_bytes)
}

fn read_opened_bounded(file: std::fs::File, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut buf = Vec::new();
    match max_bytes.checked_add(1) {
        Some(limit) => {
            file.take(limit).read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("file exceeds maximum allowed size ({max_bytes} bytes)"),
                ));
            }
        }
        None => {
            file.take(max_bytes).read_to_end(&mut buf)?;
        }
    }
    Ok(buf)
}

/// UTF-8 wrapper around [`read_file_bounded`].
pub fn read_string_bounded(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let bytes = read_file_bounded(path, max_bytes)?;
    String::from_utf8(bytes)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::path::test_helpers::TestDir;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn refuses_fifo_without_a_writer() {
        let dir = TestDir::new("fifo");
        let path = dir.path().join("pipe");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a valid C string in a private test directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        for read in [read_file_bounded, read_file_bounded_nofollow] {
            assert_eq!(
                read(&path, 10).unwrap_err().kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
    }
}
