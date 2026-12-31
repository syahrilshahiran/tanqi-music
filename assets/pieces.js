// Playing a file in pieces: Rust decodes a few seconds at a time as they are needed (`/pcm`, see
// src/audio/stream.rs) and they are laid end to end on the audio context's clock, to the frame. Only a file Rust
// can't decode is decoded here, and is then one big piece. The player (engine.js) and the analysis window's preview
// (preview.js) both play through this; what a voice is connected to, and what follows it, is theirs.
(function () {
  const START_DELAY = 0.02; // seconds
  const HEAD = 2; // seconds in a Track's first piece: short, so it starts quickly
  const PIECE = 10; // seconds in the others
  const AHEAD = 30; // seconds scheduled ahead, for when a timer or a drive is slow
  const KEEP_BEHIND = 15; // seconds kept after they were played, so a small step back is instant
  const RETRY_EVERY = 2; // seconds
  const TRIES = 3;

  // ---- a Track's audio ----

  async function get(url) {
    const resp = await fetch(url);
    if (resp.ok) return resp;
    // The app answers a file it can't serve with the reason, in words for the listener.
    const e = new Error((await resp.text()) || "couldn't load the audio file (HTTP " + resp.status + ")");
    e.status = resp.status;
    throw e;
  }

  // `track.frames` is its length: what the file says until `exact`. `pieces` are the ones worth keeping. One that
  // turns out `whole` has none yet: it needs `decodeWhole`, which takes about 23 MB a minute.
  async function open(ctx, url) {
    const track = { ctx, url, rate: ctx.sampleRate, frames: 0, exact: false, measured: false, whole: false, pieces: [] };
    try {
      await fetchPiece(track, 0, HEAD);
      return track;
    } catch (e) {
      if (e.status !== 415) throw e;
      return { ...track, whole: true };
    }
  }

  async function decodeWhole(track) {
    const bytes = await (await get(track.url)).arrayBuffer();
    const buffer = await track.ctx.decodeAudioData(bytes);
    track.frames = buffer.length;
    track.exact = true;
    track.pieces = [{ from: 0, frames: buffer.length, buffer, last: true }];
    return track;
  }

  async function fetchPiece(track, from, seconds) {
    const frames = Math.round(seconds * track.rate);
    const url = track.url.replace("/file?", "/pcm?") + `&rate=${track.rate}&from=${from}&frames=${frames}`;
    const data = await (await get(url)).arrayBuffer();
    const [channels, got, last, total] = new Uint32Array(data, 0, 4);
    const piece = { from, frames: got, last: !!last, buffer: null };
    if (got) {
      piece.buffer = track.ctx.createBuffer(channels, got, track.rate);
      for (let ch = 0; ch < channels; ch++) piece.buffer.copyToChannel(new Float32Array(data, 16 + ch * got * 4, got), ch);
    }
    if (piece.last || !(track.exact || track.measured)) track.frames = total;
    track.exact = track.exact || piece.last;
    track.pieces.push(piece);
    return piece;
  }

  // The waveform, from reading the whole file, which also tells its exact length. `turn`: see `outline` in stream.rs.
  async function outline(track, turn) {
    const o = await (await get(track.url.replace("/file?", "/outline?") + (turn ? "&turn=" + turn : ""))).json();
    if (!track.exact) track.frames = Math.round(o.seconds * track.rate);
    track.measured = true;
    return o.peaks;
  }

  const seconds = (track) => track.frames / track.rate;
  const holds = (p, frame) => p.from <= frame && frame < p.from + p.frames;

  // ---- laying pieces end to end ----

  // Where the context's clock is, in frames.
  const clock = (ctx) => ctx.currentTime * ctx.sampleRate;
  // The first whole frame a moment from now.
  const soon = (ctx) => Math.ceil(clock(ctx) + START_DELAY * ctx.sampleRate - 1e-6);

  // A Track being played from `offset` seconds on. Nothing sounds until `feed` gives it pieces. `origin` is where its
  // frame 0 is on the context's clock, in frames; unknown until the first piece. `on.fed` is called when there is
  // enough for now, `on.played` when a piece has played out, `on.ended` when the last one has.
  function voice(track, offset, on) {
    const from = Math.max(0, Math.round(offset * track.rate));
    return {
      track,
      on,
      upto: track.exact ? Math.min(from, track.frames) : from, // scheduled up to here
      origin: null,
      done: false, // scheduled to the end
      playing: new Set(),
      dropped: false,
      feeding: false,
      tries: 0,
      retryAt: 0,
      error: null,
      input: track.ctx.createGain(),
    };
  }

  // Schedules a voice's pieces until it is AHEAD of the clock. To be called often (a minimised webview throttles
  // timers, so also from `on.played`); does nothing when there is enough. Whatever is already here is scheduled before
  // this returns.
  async function feed(v) {
    const track = v.track;
    const now = () => clock(track.ctx);
    if (v.feeding || now() < v.retryAt) return;
    v.feeding = true;
    while (!v.dropped && !v.done && (v.origin === null || v.origin + v.upto - now() < AHEAD * track.rate)) {
      let piece = track.pieces.find((p) => holds(p, v.upto));
      if (!piece) {
        try {
          // The first piece after a jump is short too, for a quick start.
          piece = await fetchPiece(track, v.upto, v.origin === null ? HEAD : PIECE);
          v.tries = 0;
        } catch (e) {
          // A drive or share may come back while there is still something to play.
          v.error = e;
          v.tries++;
          v.retryAt = now() + RETRY_EVERY * track.rate;
          break;
        }
        if (v.dropped) break;
      }
      schedule(v, piece);
    }
    v.feeding = false;
    if (v.dropped) return;
    if (v.done && !v.playing.size) v.on.ended(v); // there was nothing left to play
    else if (v.on.fed) v.on.fed(v);
  }

  function schedule(v, piece) {
    const { ctx, rate, whole } = v.track;
    const inside = v.upto - piece.from;
    const frames = piece.frames - inside;
    if (frames > 0) {
      // Too late for its place (the drive was slow, or the Track before it ended first): it goes on from now.
      if (v.origin === null || v.origin + v.upto < clock(ctx)) v.origin = soon(ctx) - v.upto;
      const source = ctx.createBufferSource();
      source.buffer = inside && !whole ? rest(ctx, piece.buffer, inside) : piece.buffer;
      source.connect(v.input);
      source.onended = () => {
        source.disconnect();
        v.playing.delete(source);
        if (v.done && !v.playing.size) v.on.ended(v);
        else v.on.played(v);
      };
      source.start((v.origin + v.upto) / rate, whole ? inside / rate : 0);
      v.playing.add(source);
      v.upto += frames;
    }
    v.done = piece.last;
    // Let go of audio that is far from what is playing. The first piece stays, for going back to the start.
    const from = (position(v) - KEEP_BEHIND) * rate;
    v.track.pieces = v.track.pieces.filter((p) => p.from === 0 || (p.from + p.frames > from && p.from < v.upto + AHEAD * rate));
  }

  // A copy from frame `from` on: starting partway into a buffer may be rounded to the frame next to it.
  function rest(ctx, buffer, from) {
    const out = ctx.createBuffer(buffer.numberOfChannels, buffer.length - from, buffer.sampleRate);
    for (let ch = 0; ch < buffer.numberOfChannels; ch++) out.copyToChannel(buffer.getChannelData(ch).subarray(from), ch);
    return out;
  }

  // In seconds. Between pressing play and the first sound, or waiting for a slow drive, it stands still.
  function position(v) {
    const frame = v.origin === null ? v.upto : Math.min(clock(v.track.ctx) - v.origin, v.upto);
    return Math.max(0, frame / v.track.rate);
  }

  // Why a voice has fallen silent for good, or null: its file can't be read and all that was read is played.
  const failure = (v) => (v.tries >= TRIES && !v.playing.size ? String(v.error.message || v.error) : null);

  function drop(v) {
    v.dropped = true;
    v.playing.forEach((source) => {
      source.onended = null;
      try {
        source.stop();
      } catch (_) {}
      source.disconnect();
    });
    v.playing.clear();
    v.input.disconnect();
  }

  window.tqPieces = { open, decodeWhole, outline, seconds, clock, voice, feed, position, failure, drop };
})();
