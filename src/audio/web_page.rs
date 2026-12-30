//! Telling a web page from music. A network share whose server is signed out or failing can answer a read
//! with its error or login page, so a file named `.flac` "opens" fine and holds HTML.

use std::io::{Read, Seek, SeekFrom};

/// What to tell the listener; follows the track's name ("Skipped “Title”: …").
pub const WEB_PAGE_MESSAGE: &str = "a web page came back instead of music. If it's on a network share, reconnect or sign in again.";

/// How much of a file `is_web_page` needs to see.
const PEEK_BYTES: u64 = 64;

/// Whether `bytes`, the start of what should be an audio file, are markup (HTML, or a server's XML error).
/// No audio container starts with `<`.
pub fn is_web_page(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match bytes.trim_ascii_start() {
        [b'<', next, ..] => next.is_ascii_alphabetic() || matches!(next, b'!' | b'?'),
        _ => false,
    }
}

/// `is_web_page` for an open file, left where it was found: at the start.
pub(super) fn file_is_web_page(file: &mut std::fs::File) -> std::io::Result<bool> {
    let mut head = Vec::new();
    file.take(PEEK_BYTES).read_to_end(&mut head)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(is_web_page(&head))
}

/// Whether the file at `path` holds a web page. A file that can't be read is not called one.
pub fn path_is_web_page(path: &std::path::Path) -> bool {
    std::fs::File::open(path).and_then(|mut f| file_is_web_page(&mut f)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_a_web_page_and_audio_is_not() {
        for page in [&b"<!DOCTYPE html><html>"[..], b"\r\n  <html lang=\"en\">", b"\xEF\xBB\xBF<!doctype html>", b"<?xml version=\"1.0\"?><d:error/>"] {
            assert!(is_web_page(page), "{:?}", String::from_utf8_lossy(page));
        }
        for audio in [&b"fLaC\0\0\0\x22"[..], b"ID3\x04\0", b"\xFF\xFB\x90\x64", b"RIFF\x24\0\0\0WAVE", b"\0\0\0\x20ftypM4A ", b"", b"<"] {
            assert!(!is_web_page(audio), "{audio:?}");
        }
    }

    #[test]
    fn analysing_a_web_page_says_so() {
        let path = std::env::temp_dir().join(format!("tanqi-web-page-{}.flac", std::process::id()));
        std::fs::write(&path, "<!DOCTYPE html><title>Sign in</title>").unwrap();
        let result = crate::audio::analyze_file(path.to_str().unwrap());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(result.err().as_deref(), Some(WEB_PAGE_MESSAGE));
    }
}
