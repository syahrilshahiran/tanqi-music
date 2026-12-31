// Web Audio preview/A-B engine for AudioAnalysisModal. It plays in pieces
// (see pieces.js), NOT an <audio> element tapped through
// createMediaElementSource - that combination reliably failed with
// `NotSupportedError` on WebKitGTK even when the file and its Content-Type
// were correct, pointing at a gap in MediaElementAudioSourceNode support.
//
// Rust (src/ui/components/audio_analysis_modal.rs) drives this through
// `tqPreview.cmd(name, args)` and receives events through the emitter it
// installs with `tqPreview.setEmitter(fn)`:
//   {ev:"loaded", duration} | {ev:"duration", duration} | {ev:"error", message} | {ev:"time", t}
//   {ev:"state", playing, t} | {ev:"ended", duration}
//
// Graph:  pieces -> entry -> [peaking filters] -> preamp -> volume -> out
// `entry` is permanent so sources don't care whether any filters exist
// between it and the preamp (an already-balanced track can legitimately
// be suggested zero bands).
(function () {
  const P = window.tqPieces;
  const dbToGain = (db) => Math.pow(10, db / 20);

  let emit = () => {};

  const S = {
    ctx: null,
    track: null, // see `open` in pieces.js
    voice: null,
    entry: null,
    filters: [],
    preamp: null,
    volume: null,
    eq: { bands: [], preampDb: 0, enabled: true },
    volumeGain: 1,
    pausedAt: 0,
    playing: false,
    timer: null,
    loadToken: 0,
  };

  function ensureCtx() {
    if (!S.ctx) {
      S.ctx = new (window.AudioContext || window.webkitAudioContext)();
      buildGraph();
    }
    return S.ctx;
  }

  function buildGraph() {
    const c = S.ctx;
    S.entry = c.createGain();
    S.preamp = c.createGain();
    S.volume = c.createGain();
    S.volume.gain.value = S.volumeGain;
    S.preamp.connect(S.volume);
    S.volume.connect(c.destination);
    rebuildFilters();
  }

  // One peaking BiquadFilterNode per band; each band's own Q (bandwidth)
  // comes straight from the analysis - narrower for an isolated standout
  // frequency, wider for one spanning several adjacent points.
  function rebuildFilters() {
    const c = S.ctx;
    if (!c) return;
    S.entry.disconnect();
    S.filters.forEach((f) => f.disconnect());
    const fs = S.eq.bands.map((b) => {
      const f = c.createBiquadFilter();
      f.type = "peaking";
      f.frequency.value = b.freq;
      f.Q.value = b.q;
      return f;
    });
    if (fs.length) {
      S.entry.connect(fs[0]);
      for (let i = 0; i < fs.length - 1; i++) fs[i].connect(fs[i + 1]);
      fs[fs.length - 1].connect(S.preamp);
    } else {
      S.entry.connect(S.preamp);
    }
    S.filters = fs;
    applyEqValues();
  }

  // Live-toggling the EQ for A/B comparison only touches gains - no rebuild.
  function applyEqValues() {
    const { bands, preampDb, enabled } = S.eq;
    S.filters.forEach((f, i) => {
      f.gain.value = enabled ? bands[i].gain : 0;
    });
    if (S.preamp) S.preamp.gain.value = enabled ? dbToGain(preampDb) : 1;
  }

  function position() {
    return S.playing && S.voice ? P.position(S.voice) : S.pausedAt;
  }

  function startTimer() {
    stopTimer();
    S.timer = setInterval(() => {
      if (S.playing) emit({ ev: "time", t: position() });
      keepUp();
    }, 50);
  }
  function stopTimer() {
    if (S.timer) clearInterval(S.timer);
    S.timer = null;
  }

  function keepUp() {
    if (!S.playing || !S.voice) return;
    const message = P.failure(S.voice);
    if (message) {
      pause();
      emit({ ev: "error", message });
      return;
    }
    P.feed(S.voice);
  }

  function stopVoice() {
    if (S.voice) P.drop(S.voice);
    S.voice = null;
  }

  function onEnded(voice) {
    stopVoice();
    stopTimer();
    S.playing = false;
    S.pausedAt = P.seconds(voice.track);
    emit({ ev: "ended", duration: S.pausedAt });
  }

  function playFrom(offset) {
    const c = ensureCtx();
    if (c.state === "suspended") c.resume();
    if (!S.track) return;
    stopVoice();
    S.voice = P.voice(S.track, offset, { ended: onEnded, played: keepUp });
    S.voice.input.connect(S.entry);
    S.playing = true;
    S.pausedAt = offset;
    startTimer();
    emit({ ev: "state", playing: true, t: offset });
    keepUp();
  }

  function pause() {
    if (!S.playing || !S.voice) return;
    const t = position();
    stopVoice();
    stopTimer();
    S.playing = false;
    S.pausedAt = t;
    emit({ ev: "state", playing: false, t });
  }

  async function load(url) {
    const token = ++S.loadToken;
    try {
      const track = await P.open(ensureCtx(), url);
      if (track.whole && token === S.loadToken) await P.decodeWhole(track);
      if (token !== S.loadToken) return; // closed/reloaded meanwhile
      S.track = track;
      S.pausedAt = 0;
      const said = P.seconds(track);
      emit({ ev: "loaded", duration: said });
      // What the file says of its length can be a guess.
      if (track.exact) return;
      await P.outline(track).catch(() => {});
      if (token === S.loadToken && P.seconds(track) !== said) emit({ ev: "duration", duration: P.seconds(track) });
    } catch (e) {
      if (token !== S.loadToken) return;
      emit({ ev: "error", message: String((e && e.message) || e) });
    }
  }

  function close() {
    S.loadToken++;
    stopTimer();
    stopVoice();
    if (S.ctx) {
      try {
        S.ctx.close();
      } catch (_) {}
    }
    S.ctx = null;
    S.track = null;
    S.entry = S.preamp = S.volume = null;
    S.filters = [];
    S.playing = false;
    S.pausedAt = 0;
  }

  const handlers = {
    // Reset for a fresh modal: drops any previous session.
    open() {
      close();
    },
    // args: {bands:[{freq,gain,q}], preampDb, enabled}. A changed band
    // count/frequency rebuilds the chain; otherwise only gains update.
    setEq(a) {
      const prev = S.eq.bands;
      S.eq = a;
      if (!S.ctx) return;
      const same = prev.length === a.bands.length && prev.every((b, i) => b.freq === a.bands[i].freq && b.q === a.bands[i].q);
      if (same) applyEqValues();
      else rebuildFilters();
    },
    // args: {gain} - the same squared master volume the main engine uses.
    setVolume(a) {
      S.volumeGain = a.gain;
      if (S.volume && S.ctx) S.volume.gain.setTargetAtTime(a.gain, S.ctx.currentTime, 0.015);
    },
    load(a) {
      return load(a.url);
    },
    play(a) {
      playFrom(a.offset || 0);
    },
    pause,
    seek(a) {
      S.pausedAt = a.t;
      if (S.playing) playFrom(a.t);
    },
    close,
  };

  window.tqPreview = {
    setEmitter(fn) {
      emit = fn;
    },
    cmd(name, args) {
      const h = handlers[name];
      if (h) return h(args || {});
    },
  };
})();
