use super::*;

const TESTDATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/audio/testdata");

/// The whole song in one piece, per channel.
fn whole(path: &str, rate: u32) -> Vec<Vec<f32>> {
    let p = Stream::open(Path::new(path), rate).unwrap().read(0, 100 * rate as usize).unwrap();
    assert!(p.last);
    assert_eq!(p.total as usize, p.frames);
    p.samples.chunks(p.frames).map(|c| c.to_vec()).collect()
}

/// A WAV of `f(frame)` in stereo, the right channel upside down.
fn wav(rate: u32, frames: usize, f: impl Fn(usize) -> f64) -> tempfile::Song {
    let mut b = Vec::new();
    let len = (frames * 4) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    for n in [1u16, 2] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 4).to_le_bytes());
    for n in [4u16, 16] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.extend_from_slice(b"data");
    b.extend_from_slice(&len.to_le_bytes());
    for i in 0..frames {
        let s = (f(i) * 32767.0).round() as i16;
        b.extend_from_slice(&s.to_le_bytes());
        b.extend_from_slice(&(-s).to_le_bytes());
    }
    tempfile::Song::new("wav", &b)
}

/// A file that goes away with the test.
mod tempfile {
    pub struct Song(pub String);
    impl Song {
        pub fn new(ext: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!("tanqi-stream-{}.{ext}", uuid::Uuid::new_v4()));
            std::fs::write(&path, bytes).unwrap();
            Song(path.to_str().unwrap().to_string())
        }
    }
    impl Drop for Song {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

fn tone(rate: u32, hz: f64) -> impl Fn(usize) -> f64 {
    move |i| 0.5 * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin()
}

#[test]
fn pieces_laid_end_to_end_are_the_whole_song_whatever_their_size_and_rate() {
    let song = wav(44_100, 100_000, |i| tone(44_100, 440.0)(i) + tone(44_100, 9_000.0)(i) * 0.5);
    let ogg = format!("{TESTDATA}/tone.ogg");
    let alac = format!("{TESTDATA}/tone-alac.m4a");
    let mp3 = format!("{TESTDATA}/tone.mp3");
    let aac = format!("{TESTDATA}/tone-aac.m4a");
    for path in [&song.0, &ogg, &alac, &mp3, &aac] {
        for rate in [44_100, 48_000, 32_000, 96_000] {
            let all = whole(path, rate);
            let mut s = Stream::open(Path::new(path), rate).unwrap();
            let (mut joined, mut from) = (vec![vec![]; all.len()], 0);
            for size in [1, 777, 4096, 30_001].into_iter().cycle() {
                let p = s.read(from, size).unwrap();
                p.samples.chunks(p.frames.max(1)).zip(&mut joined).for_each(|(c, j)| j.extend_from_slice(c));
                from += p.frames as u64;
                if p.last {
                    break;
                }
                assert_eq!(p.frames, size);
            }
            assert!(joined == all, "{path} at {rate}");
        }
    }
}

#[test]
fn a_piece_after_a_jump_is_the_same_as_without() {
    let long = wav(44_100, 44_100 * 12, |i| tone(44_100, 440.0)(i));
    let files = ["tone.ogg", "tone-alac.m4a", "tone.mp3", "tone-aac.m4a"].map(|f| format!("{TESTDATA}/{f}"));
    for path in files.iter().chain([&long.0]) {
        let all = whole(path, 48_000);
        let len = all[0].len();
        let mut s = Stream::open(Path::new(path), 48_000).unwrap();
        for from in [len - 5_000, 0, len / 2, 100, len * 9 / 10, len - 1] {
            let p = s.read(from as u64, 4_000).unwrap();
            let expected = &all[0][from..(from + 4_000).min(len)];
            assert_eq!(p.frames, expected.len());
            let off = p.samples.iter().zip(expected).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            // AAC fills in some of its noise at random.
            let fine = if path.ends_with("aac.m4a") { 1e-3 } else { 1e-4 };
            assert!(off < fine, "{path} from {from} of {len}: off by {off}");
        }
        // Past the end there is nothing, which is no error.
        let p = s.read(len as u64 + 200_000, 100).unwrap();
        assert_eq!((p.frames, p.last), (0, true), "{path}");
    }
}

/// Encoders put silence around the song; every format has its own way to say how much.
#[test]
fn padding_around_the_song_is_left_out() {
    // Two seconds of a 440 Hz sine each, which starts at zero, going up.
    for (file, rate) in [("tone.ogg", 44_100u32), ("tone-alac.m4a", 44_100), ("tone.mp3", 44_100), ("tone-aac.m4a", 44_100)] {
        let all = whole(&format!("{TESTDATA}/{file}"), rate);
        assert_eq!(all[0].len(), 88_200, "{file}");
        // Compared with a perfect sine, leaving out the edges, which lossy formats smear.
        let sine: Vec<f64> = (0..88_200).map(tone(rate, 440.0)).collect();
        let (mut dot, mut a2, mut b2) = (0.0, 0.0, 0.0);
        for i in 3_000..85_000 {
            let (a, b) = (all[0][i] as f64, sine[i]);
            (dot, a2, b2) = (dot + a * b, a2 + a * a, b2 + b * b);
        }
        let alike = dot / (a2 * b2).sqrt();
        assert!(alike > 0.999, "{file} is shifted: {alike}");
    }
}

#[test]
fn changing_the_sample_rate_keeps_the_sound_and_adds_nothing() {
    for (from, to) in [(44_100u32, 48_000u32), (48_000, 44_100), (96_000, 48_000), (22_050, 48_000)] {
        for hz in [100.0, 1_000.0, 9_000.0] {
            let song = wav(from, from as usize, tone(from, hz));
            let got = whole(&song.0, to);
            assert_eq!(got[0].len(), to as usize);
            let ideal = tone(to, hz);
            let worst = (2_000..to as usize - 2_000).map(|i| (got[0][i] as f64 - ideal(i)).abs()).fold(0.0, f64::max);
            // 16-bit steps of the test file itself are 3e-5.
            assert!(worst < 1e-4, "{hz} Hz, {from} to {to}: {worst}");
            assert!(got[1].iter().zip(&got[0]).all(|(r, l)| (r + l).abs() < 1e-4));
        }
    }
    // A pitch the lower rate can't hold disappears instead of coming back as another.
    let song = wav(96_000, 96_000, tone(96_000, 30_000.0));
    let got = whole(&song.0, 48_000);
    assert!(got[0][2_000..46_000].iter().all(|s| s.abs() < 1e-4));
}

#[test]
fn the_outline_has_the_shape_and_the_exact_length() {
    // Quiet in the first half, loud in the second.
    let song = wav(44_100, 88_200, |i| tone(44_100, 440.0)(i) * if i < 44_100 { 0.25 } else { 1.0 });
    let o = outline(&song.0, None).unwrap();
    assert_eq!((o.peaks.len(), o.seconds), (100, 2.0));
    assert!((o.peaks[10] - 0.25).abs() < 0.02 && o.peaks[90] > 0.98, "{:?}", o.peaks);
    assert_eq!(outline(&format!("{TESTDATA}/tone.mp3"), Some(5)).unwrap().seconds, 2.0);
    assert!(outline(&song.0, Some(4)).is_err(), "a later turn has begun");
}

#[test]
fn what_symphonia_cannot_play_properly_is_left_to_the_webview() {
    let junk = tempfile::Song::new("mp3", b"not music at all, not even a little bit of it");
    assert!(matches!(piece(&junk.0, 48_000, 0, 100), Err(Refused::Unsuitable(_))));
    assert!(matches!(piece("/nonexistent/x.flac", 48_000, 0, 100), Err(Refused::Unsuitable(_))));
    // No small common step with the output rate.
    let odd = wav(44_101, 1_000, |_| 0.0);
    assert!(matches!(piece(&odd.0, 48_000, 0, 100), Err(Refused::Unsuitable(_))));
}

#[test]
fn a_piece_travels_as_a_short_header_and_its_samples() {
    let song = wav(48_000, 3, |i| [0.0, 0.5, -0.5][i]);
    let b = piece(&song.0, 48_000, 1, 10).unwrap().to_bytes();
    let head: Vec<u32> = b[..16].chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    assert_eq!(head, [2, 2, 1, 3]);
    let samples: Vec<f32> = b[16..].chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
    assert_eq!(samples.iter().map(|s| (s * 10.0).round() as i32).collect::<Vec<_>>(), [5, -5, -5, 5]);
}
