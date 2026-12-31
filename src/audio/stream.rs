//! Playback audio in pieces: any stretch of a song as samples at the rate the webview's audio runs at, decoded
//! when it is asked for, so a song never has to be in memory whole.
//!
//! A piece depends only on the file and the stretch asked for, never on what was asked before. Pieces laid end to
//! end are therefore the same samples as the whole song, also after a jump.

use super::mp4;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_MP3, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Why there is no piece.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Symphonia can't play this file properly; the webview may.
    Unsuitable(String),
    /// It played so far, and now it can't be read.
    Failed(String),
}

pub struct Piece {
    pub channels: usize,
    pub frames: usize,
    /// The song ends with this piece.
    pub last: bool,
    /// Length of the song in frames: exact in the last piece, before that what the file says of itself.
    pub total: u64,
    /// One channel after the other.
    pub samples: Vec<f32>,
}

impl Piece {
    /// What the webview gets: four little-endian u32 (channels, frames, last, total) and the samples as f32.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.samples.len() * 4);
        for n in [self.channels as u32, self.frames as u32, self.last as u32, self.total.min(u32::MAX as u64) as u32] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        for s in &self.samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }
}

/// Decoded before the place jumped to, so codecs whose blocks lean on earlier ones have settled when it is reached.
const PREROLL_FRAMES: u64 = 8192;
/// Files that fail over and over are given up on, rather than played as silence.
const MAX_BAD_PACKETS: usize = 200;

/// A file being decoded, in frames of its own sample rate. Frame 0 is the first one meant to be heard.
struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    rate: u32,
    /// Seconds per timestamp unit, as a fraction.
    time_base: (u64, u64),
    /// Encoder padding: frames before the first and from the end on that are not part of the song.
    skip: u64,
    stop: Option<u64>,
    /// The same at the end of an MP3, counted back from wherever that turns out to be.
    padding: u64,
    /// What the file says its length is.
    length: Option<u64>,
    /// Decoded and still needed, per channel; the first one is frame `start`.
    buf: Vec<Vec<f32>>,
    start: u64,
    /// Media frame (padding included) that the next packet starts at; unknown right after opening or a jump.
    at: Option<u64>,
    /// Frames before this are dropped as they come.
    from: u64,
    end: Option<u64>,
    bad: usize,
    good: bool,
}

impl Source {
    fn open(path: &Path) -> Result<Self, String> {
        let format = Self::probe(path, true)?;
        // Symphonia drops an MP3's padding by its frame count, which can be a guess or belong to only the first of
        // several files joined together, and then drops music with it. Tanqi sees to it itself (see `padding`).
        let mp3 = format.tracks().iter().any(|t| t.codec_params.codec == CODEC_TYPE_MP3);
        Self::new(path, if mp3 { Self::probe(path, false)? } else { format })
    }

    fn probe(path: &Path, enable_gapless: bool) -> Result<Box<dyn FormatReader>, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        symphonia::default::get_probe()
            .format(
                &hint,
                MediaSourceStream::new(Box::new(file), Default::default()),
                &FormatOptions { enable_gapless, ..Default::default() },
                &MetadataOptions::default(),
            )
            .map(|p| p.format)
            .map_err(|e| e.to_string())
    }

    fn new(path: &Path, format: Box<dyn FormatReader>) -> Result<Self, String> {
        let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("no audio in it")?;
        let (track_id, params) = (track.id, track.codec_params.clone());
        let rate = params.sample_rate.ok_or("no sample rate")?;
        // High-efficiency AAC keeps its treble in an extension Symphonia ignores. Its core runs at half the rate,
        // so at most 24 kHz, and that rate is often the only sign of it.
        if params.codec == CODEC_TYPE_AAC && rate <= 24_000 {
            return Err("may be high-efficiency AAC".into());
        }
        let decoder =
            symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
        let mut trim = mp4::trim(path, rate).unwrap_or_default();
        let mut padding = 0;
        if let (CODEC_TYPE_MP3, Some(before), Some(after)) = (params.codec, params.delay, params.padding) {
            trim.skip = before as u64;
            padding = after as u64;
        }
        let whole = params.n_frames.map(|n| match params.time_base {
            Some(tb) => n * tb.numer as u64 * rate as u64 / tb.denom as u64,
            None => n,
        });
        let length = trim.stop.or(whole).map(|n| n.saturating_sub(trim.skip + padding));
        let mut source = Source {
            format,
            decoder,
            track_id,
            rate,
            time_base: params.time_base.map_or((1, rate as u64), |tb| (tb.numer as u64, tb.denom as u64)),
            skip: trim.skip,
            stop: trim.stop,
            padding,
            length,
            buf: vec![],
            start: 0,
            at: None,
            from: 0,
            end: None,
            bad: 0,
            good: false,
        };
        // How many channels there are only the sound itself says for sure.
        while source.buf.is_empty() && source.end.is_none() {
            source.decode_packet()?;
        }
        if !(1..=2).contains(&source.buf.len()) {
            return Err(format!("{} channels", source.buf.len()));
        }
        Ok(source)
    }

    fn filled_to(&self) -> u64 {
        self.start + self.buf.first().map_or(0, |b| b.len() as u64)
    }

    /// Decodes one more packet into `buf`, or finds the end.
    fn decode_packet(&mut self) -> Result<(), String> {
        let packet = match self.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.finish(self.filled_to().saturating_sub(self.padding));
                return Ok(());
            }
            Err(SymphoniaError::ResetRequired) => {
                self.finish(self.filled_to().saturating_sub(self.padding));
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != self.track_id {
            return Ok(());
        }
        let (n, d) = self.time_base;
        let to_frames = |t: u64| ((t as u128 * n as u128 * self.rate as u128 + d as u128 / 2) / d as u128) as u64;
        let at = self.at.unwrap_or_else(|| to_frames(packet.ts()));
        let mut samples = Vec::new();
        let (frames, channels) = match self.decoder.decode(&packet) {
            Ok(decoded) => {
                let (frames, spec) = (decoded.frames(), *decoded.spec());
                if frames > 0 {
                    let mut planar = SampleBuffer::<f32>::new(frames as u64, spec);
                    planar.copy_planar_ref(decoded);
                    samples = planar.samples().to_vec();
                }
                self.bad = 0;
                self.good |= frames > 0;
                (frames, spec.channels.count())
            }
            // A damaged spot is silence of the same length, so what follows stays in its place.
            Err(SymphoniaError::DecodeError(e)) => {
                self.bad += 1;
                if self.bad > MAX_BAD_PACKETS {
                    return Err(format!("too much of it is damaged ({e})"));
                }
                (to_frames(packet.dur()) as usize, self.buf.len())
            }
            Err(e) => return Err(e.to_string()),
        };
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        if self.at.is_none() && samples.is_empty() {
            return Ok(()); // still settling after a jump: the next packet says where it is
        }
        self.at = Some(at + frames as u64);
        if self.buf.is_empty() {
            self.buf = vec![vec![]; channels];
        }
        // Only frames of the song itself, from `from` on.
        let stop = self.stop.unwrap_or(u64::MAX);
        let lo = (self.from + self.skip).max(self.skip + self.filled_to()).clamp(at, at + frames as u64) - at;
        let hi = stop.clamp(at, at + frames as u64) - at;
        if lo < hi {
            // What couldn't be decoded at the very start is missing here, and counts as silence.
            let missing = at + lo - self.skip - self.filled_to();
            if missing > self.rate as u64 * 10 {
                return Err("its timing is damaged".into());
            }
            self.buf.iter_mut().for_each(|b| b.resize(b.len() + missing as usize, 0.0));
            for (ch, out) in self.buf.iter_mut().enumerate() {
                match samples.get(ch.min(channels - 1) * frames..) {
                    Some(s) if !samples.is_empty() => out.extend_from_slice(&s[lo as usize..hi as usize]),
                    _ => out.resize(out.len() + (hi - lo) as usize, 0.0),
                }
            }
        }
        if at + frames as u64 >= stop {
            self.finish(stop - self.skip);
        }
        Ok(())
    }

    fn finish(&mut self, end: u64) {
        self.end = Some(end);
        let keep = end.saturating_sub(self.start) as usize;
        self.buf.iter_mut().for_each(|b| b.truncate(keep));
    }

    /// Makes frames `from..to` available, as far as the song goes.
    fn need(&mut self, from: u64, to: u64) -> Result<(), String> {
        let behind = from < self.start;
        // Decoding on is cheaper than a jump up to a point, and always right.
        let far = from > self.filled_to() + self.rate as u64 * 2;
        if (behind || far) && self.end.is_none_or(|e| from < e || behind) {
            self.jump(from)?;
        }
        // What may turn out to be padding is not given out.
        while self.end.is_none() && self.filled_to() < to + self.padding {
            self.decode_packet()?;
        }
        Ok(())
    }

    fn jump(&mut self, from: u64) -> Result<(), String> {
        let (n, d) = self.time_base;
        let ts = ((from + self.skip).saturating_sub(PREROLL_FRAMES) as u128 * d as u128 / (n as u128 * self.rate as u128)) as u64;
        self.buf.iter_mut().for_each(Vec::clear);
        self.start = from;
        self.from = from;
        self.at = None;
        self.end = None;
        self.bad = 0;
        match self.format.seek(SeekMode::Accurate, SeekTo::TimeStamp { ts, track_id: self.track_id }) {
            Ok(_) => {}
            // Past the end.
            Err(SymphoniaError::SeekError(_)) => self.finish(from),
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => self.finish(from),
            Err(e) => return Err(e.to_string()),
        }
        self.decoder.reset();
        Ok(())
    }

    /// Lets go of everything before `frame`.
    fn forget_before(&mut self, frame: u64) {
        let n = (frame.saturating_sub(self.start) as usize).min(self.buf[0].len());
        self.buf.iter_mut().for_each(|b| drop(b.drain(..n)));
        self.start += n as u64;
    }
}

/// Windowed-sinc sample-rate conversion between whole-number rates. Output frame `k` is computed from its place in
/// the song alone, which is what makes pieces join exactly.
struct Resampler {
    from: u64,
    to: u64,
    /// Source frames used on each side of a point.
    half: usize,
    phases: Vec<Vec<f32>>,
}

/// Zero crossings on each side: more is a steeper filter. This keeps everything up to 20 kHz at 44.1 kHz.
const ZERO_CROSSINGS: f64 = 32.0;
/// Shape of the Kaiser window: leftovers are about 100 dB down.
const KAISER_BETA: f64 = 10.0;

impl Resampler {
    /// None for a pair of rates with no small common step, which would need an enormous table.
    fn new(from: u32, to: u32) -> Option<Self> {
        let gcd = |mut a: u32, mut b: u32| {
            while b > 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let g = gcd(from, to);
        let (from, to) = (from / g, to / g);
        if to > 2000 || from as f64 / to as f64 > 32.0 {
            return None;
        }
        if from == to {
            return Some(Resampler { from: 1, to: 1, half: 0, phases: vec![] });
        }
        // Slowing down, everything the new rate can't hold has to go.
        let cutoff = 0.95 * (to as f64 / from as f64).min(1.0);
        let half = (ZERO_CROSSINGS / cutoff).ceil() as usize;
        let bessel = |x: f64| {
            let (mut sum, mut term, mut n) = (1.0, 1.0, 1.0);
            while term > sum * 1e-12 {
                term *= (x / 2.0 / n) * (x / 2.0 / n);
                sum += term;
                n += 1.0;
            }
            sum
        };
        let window0 = bessel(KAISER_BETA);
        let phases = (0..to)
            .map(|p| {
                let frac = p as f64 / to as f64;
                let taps: Vec<f64> = (0..half * 2)
                    .map(|i| {
                        // Distance from the point to source frame `i` of those around it.
                        let x = i as f64 - (half as f64 - 1.0) - frac;
                        let w = 1.0 - (x / half as f64).powi(2);
                        if w <= 0.0 {
                            return 0.0;
                        }
                        let a = std::f64::consts::PI * x * cutoff;
                        let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                        sinc * bessel(KAISER_BETA * w.sqrt()) / window0
                    })
                    .collect();
                // Every phase passes a steady level unchanged.
                let sum: f64 = taps.iter().sum();
                taps.iter().map(|t| (t / sum) as f32).collect()
            })
            .collect();
        Some(Resampler { from: from as u64, to: to as u64, half, phases })
    }

    /// Source frames that output frames `from..to` are made of.
    fn needs(&self, from: u64, to: u64) -> (u64, u64) {
        let half = self.half as u64;
        ((from * self.from / self.to).saturating_sub(half), to.saturating_sub(1) * self.from / self.to + half + 1)
    }

    /// How many frames `n` source frames become.
    fn length(&self, n: u64) -> u64 {
        (n * self.to).div_ceil(self.from)
    }

    /// Adds output frames `from..to` to `out`; `src` starts at source frame `start`, and beyond it is silence.
    fn run(&self, src: &[f32], start: u64, from: u64, to: u64, out: &mut Vec<f32>) {
        if self.half == 0 {
            let lo = (from - start) as usize;
            out.extend_from_slice(&src[lo..lo + (to - from) as usize]);
            return;
        }
        for k in from..to {
            let (i, phase) = (k * self.from / self.to, (k * self.from % self.to) as usize);
            let taps = &self.phases[phase];
            // Place in `src` of the first tap; negative before the song.
            let first = i as i64 - (self.half as i64 - 1) - start as i64;
            let skip = (-first).max(0) as usize;
            let lo = (first + skip as i64) as usize;
            let sum: f32 = match src.get(lo..) {
                Some(s) => {
                    let taps = &taps[skip.min(taps.len())..];
                    let n = taps.len().min(s.len());
                    // Eight running sums, which the compiler turns into vector code.
                    let (s, taps) = (&s[..n], &taps[..n]);
                    let mut acc = [0f32; 8];
                    let (a, b) = (s.chunks_exact(8), taps.chunks_exact(8));
                    let tail: f32 = a.remainder().iter().zip(b.remainder()).map(|(x, y)| x * y).sum();
                    for (x, y) in a.zip(b) {
                        for j in 0..8 {
                            acc[j] += x[j] * y[j];
                        }
                    }
                    acc.iter().sum::<f32>() + tail
                }
                None => 0.0,
            };
            out.push(sum);
        }
    }
}

struct Stream {
    source: Source,
    resampler: Resampler,
    /// Where the piece after the last one starts.
    next: u64,
}

impl Stream {
    fn open(path: &Path, rate: u32) -> Result<Self, String> {
        let source = Source::open(path)?;
        let resampler = Resampler::new(source.rate, rate).ok_or_else(|| format!("an unusual sample rate ({})", source.rate))?;
        Ok(Stream { source, resampler, next: 0 })
    }

    fn read(&mut self, from: u64, frames: usize) -> Result<Piece, String> {
        // One more than asked for, to know whether anything follows.
        let (lo, hi) = self.resampler.needs(from, from + frames as u64 + 1);
        self.source.need(lo, hi)?;
        let end = self.source.end.map(|e| self.resampler.length(e));
        let to = (from + frames as u64).min(end.unwrap_or(u64::MAX)).max(from);
        let mut samples = Vec::with_capacity((to - from) as usize * self.source.buf.len());
        for ch in &self.source.buf {
            if to > from {
                self.resampler.run(ch, self.source.start, from, to, &mut samples);
            }
        }
        self.next = to;
        self.source.forget_before(self.resampler.needs(to, to + 1).0);
        Ok(Piece {
            channels: self.source.buf.len(),
            frames: (to - from) as usize,
            last: end.is_some_and(|e| to >= e),
            total: end.or(self.source.length.map(|n| self.resampler.length(n))).unwrap_or(0).max(to),
            samples,
        })
    }
}

/// An open file is let go of when nothing was asked of it for this long, so a paused song doesn't keep a drive busy.
pub const IDLE: Duration = Duration::from_secs(60);
const MAX_OPEN: usize = 4;

struct Open {
    path: String,
    rate: u32,
    used: Instant,
    stream: Stream,
}

/// The songs being played, kept open between pieces.
static OPEN: Mutex<Vec<Open>> = Mutex::new(Vec::new());

/// Frames `from..from + frames` of the song at `path`, at `rate` a second. Decodes, so not for an async thread.
pub fn piece(path: &str, rate: u32, from: u64, frames: usize) -> Result<Piece, Refused> {
    let kept = {
        let mut open = OPEN.lock().unwrap();
        open.retain(|o| o.used.elapsed() < IDLE);
        let ours = |o: &Open| o.path == path && o.rate == rate;
        let exact = open.iter().position(|o| ours(o) && o.stream.next == from);
        // A second one of the same song may be the next in the queue.
        let other = || open.iter().position(ours).filter(|_| open.iter().filter(|o| ours(o)).count() > 1);
        exact.or_else(other).map(|i| open.remove(i).stream)
    };
    let mut stream = match kept {
        Some(s) => s,
        None => Stream::open(Path::new(path), rate).map_err(Refused::Unsuitable)?,
    };
    let piece = stream.read(from, frames).map_err(Refused::Failed)?;
    if !stream.source.good {
        return Err(Refused::Unsuitable("nothing in it could be decoded".into()));
    }
    let mut open = OPEN.lock().unwrap();
    if open.len() >= MAX_OPEN {
        open.remove(0);
    }
    open.push(Open { path: path.to_string(), rate, used: Instant::now(), stream });
    Ok(piece)
}

/// Closes the files nothing was asked of lately. `piece` does it too, but only when there is a next piece.
pub fn close_idle() {
    OPEN.lock().unwrap().retain(|o| o.used.elapsed() < IDLE);
}

/// The whole song at a glance: the loudest moment of each of its `BARS` parts, 0 to 1, and its exact length.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Outline {
    pub peaks: Vec<f32>,
    pub seconds: f64,
}

const BARS: usize = 100;
/// Frames looked at as one before the length, and with it the size of a bar, is known.
const GRAIN: usize = 512;

static LATEST: AtomicU64 = AtomicU64::new(0);

/// Reads the song at `path` through for its outline. `turn` grows with every song the user picks: an outline asked
/// for in an earlier turn is given up, as nobody is waiting for it any more. Without a turn it always finishes.
pub fn outline(path: &str, turn: Option<u64>) -> Result<Outline, String> {
    LATEST.fetch_max(turn.unwrap_or(0), Ordering::Relaxed);
    let mut source = Source::open(Path::new(path))?;
    let mut grains: Vec<f32> = Vec::new();
    loop {
        if turn.is_some_and(|t| LATEST.load(Ordering::Relaxed) > t) {
            return Err("no longer wanted".into());
        }
        source.need(source.start, source.start + (GRAIN * 64) as u64)?;
        let ready = source.buf[0].len();
        let whole = if source.end.is_some() { ready } else { (ready - source.padding as usize) / GRAIN * GRAIN };
        grains.extend(source.buf[0][..whole].chunks(GRAIN).map(|g| g.iter().fold(0f32, |m, s| m.max(s.abs()))));
        if source.end.is_some() {
            break;
        }
        source.forget_before(source.start + whole as u64);
    }
    let bars: Vec<f32> = (0..BARS)
        .map(|b| {
            let (lo, hi) = (b * grains.len() / BARS, ((b + 1) * grains.len()).div_ceil(BARS));
            grains[lo..hi].iter().fold(0f32, |m, g| m.max(*g))
        })
        .collect();
    let loudest = bars.iter().fold(0.0001f32, |m, b| m.max(*b));
    Ok(Outline {
        peaks: bars.iter().map(|b| b / loudest).collect(),
        seconds: source.end.unwrap_or(0) as f64 / source.rate as f64,
    })
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
