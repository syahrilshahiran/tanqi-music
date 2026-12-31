//! The padding AAC encoders put before and after a song in an MP4 file (.m4a), which Symphonia leaves in. Left in,
//! it is a short silence at every join of an album meant to play through.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// In frames: where the song starts in the decoded audio, and where it stops (None: at the end).
#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub(super) struct Trim {
    pub skip: u64,
    pub stop: Option<u64>,
}

/// None when it is not an MP4 file or doesn't say.
pub(super) fn trim(path: &Path, rate: u32) -> Option<Trim> {
    let moov = read_moov(path)?;
    itunes(&moov).or_else(|| edit_list(&moov, rate as u64))
}

/// Covers live in there too, so it can be a few megabytes; more is not a song.
const MAX_MOOV: u64 = 64 * 1024 * 1024;

fn read_moov(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut pos = 0u64;
    let mut first = true;
    loop {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 16];
        f.read_exact(&mut head[..8]).ok()?;
        if std::mem::take(&mut first) && &head[4..8] != b"ftyp" {
            return None;
        }
        let (size, body) = match be(&head, 0, 4)? {
            1 => {
                f.read_exact(&mut head[8..]).ok()?;
                (be(&head, 8, 8)?, 16)
            }
            n => (n, 8),
        };
        if &head[4..8] == b"moov" {
            let len = size.checked_sub(body).filter(|n| *n <= MAX_MOOV)?;
            let mut out = vec![0; len as usize];
            f.read_exact(&mut out).ok()?;
            return Some(out);
        }
        pos = pos.checked_add(size.max(8))?;
    }
}

/// `n` bytes at `at` as a big-endian number.
fn be(b: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(b.get(at..at + n)?.iter().fold(0, |v, x| v << 8 | *x as u64))
}

/// The boxes directly inside `b`.
fn boxes(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = b;
    std::iter::from_fn(move || {
        let size = be(rest, 0, 4)? as usize;
        let (name, body) = (rest.get(4..8)?, rest.get(8..size)?);
        rest = &rest[size..];
        Some((name, body))
    })
}

fn find<'a>(b: &'a [u8], path: &[&[u8]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, name| boxes(b).find(|(n, _)| n == name).map(|(_, body)| body))
}

/// iTunes and others note it in a tag, exactly: " 00000000 <before> <after> <length> ...", in hex.
fn itunes(moov: &[u8]) -> Option<Trim> {
    let at = moov.windows(8).position(|w| w == b"iTunSMPB")?;
    let near = &moov[at + 8..moov.len().min(at + 200)];
    // Tag name, then a `data` box: its kind and locale (8 bytes), then the text.
    let data = near.windows(4).position(|w| w == b"data")? + 12;
    let text: String = near.get(data..)?.iter().take_while(|b| b.is_ascii_hexdigit() || **b == b' ').map(|b| *b as char).collect();
    let n: Vec<u64> = text.split_whitespace().take(4).map(|h| u64::from_str_radix(h, 16).ok()).collect::<Option<_>>()?;
    let (skip, length) = (*n.get(1)?, *n.get(3)?);
    (length > 0).then_some(Trim { skip, stop: Some(skip + length) })
}

/// Everyone else says which part of the audio to present. Only the usual single part is understood.
fn edit_list(moov: &[u8], rate: u64) -> Option<Trim> {
    // Version 1 boxes have 64-bit times.
    let times = |b: &[u8]| {
        let wide = *b.first()? == 1;
        let (at, n) = if wide { (20, 8) } else { (12, 4) };
        Some((be(b, at, 4)?, be(b, at + 4, n)?)) // units a second, length
    };
    let (movie_scale, _) = times(find(moov, &[b"mvhd"])?)?;
    let sound = boxes(moov)
        .filter(|(n, _)| n == b"trak")
        .map(|(_, t)| t)
        .find(|t| find(t, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)) == Some(b"soun"))?;
    let (scale, length) = times(find(sound, &[b"mdia", b"mdhd"])?)?;
    let list = find(sound, &[b"edts", b"elst"])?;
    let n = if *list.first()? == 1 { 8 } else { 4 };
    let nothing = if n == 8 { u64::MAX } else { u32::MAX as u64 }; // an empty part: a delay before the sound
    let parts: Vec<(u64, u64)> = (0..be(list, 4, 4)?.min(16) as usize)
        .map(|i| 8 + i * (n * 2 + 4))
        .map(|at| Some((be(list, at, n)?, be(list, at + n, n)?)))
        .collect::<Option<_>>()?;
    let mut parts = parts.into_iter().filter(|p| p.1 != nothing);
    let (Some((shown, from)), None) = (parts.next(), parts.next()) else { return None };
    if scale == 0 || movie_scale == 0 {
        return None;
    }
    let frames = |t: u64, per_second: u64| (t as u128 * rate as u128 / per_second as u128) as u64;
    let (skip, all) = (frames(from, scale), frames(length, scale));
    let stop = skip + frames(shown, movie_scale);
    // The part's length is often only in milliseconds; the audio's own is exact when it says the same.
    let slack = rate / movie_scale + 1;
    let stop = if shown == 0 || stop + slack >= all { all } else { stop };
    (stop > skip).then_some(Trim { skip, stop: Some(stop) })
}
