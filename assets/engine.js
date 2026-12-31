// Web Audio playback engine. The Rust side (src/ui/player.rs) owns the
// queue / shuffle / repeat / EQ state and drives this through
// `tqEngine.cmd(...)`; this file owns only what has to live in the webview -
// the AudioContext graph, decoded audio and gapless scheduling - and
// reports back through the emitter installed with `tqEngine.setEmitter`.
//
// A Track is played in pieces of a few seconds (see pieces.js).
//
// Graph:  pieces -> input -> [tone-EQ filters] -> preamp -> normGain -> entry ->
//         [correction filters -> correction preamp] -> master -> volume -> out
// Everything up to `entry` is a voice, one per Track: at a gapless join two
// Tracks are scheduled at once, each with the EQ and level meant for it.
// `entry` and `master` are permanent so the correction can be rebuilt
// mid-playback without touching a live source's connection.
(function () {
  const WAVEFORM_BARS = 100;
  const FETCH_AHEAD = 45; // seconds before the end, for a Track that has to be decoded whole
  const P = window.tqPieces;
  const dbToGain = (db) => Math.pow(10, db / 20);

  // Rust installs this (see `Player` in ui/player.rs) to receive events.
  let emit = () => {};

  const S = {
    ctx: null,
    entry: null,
    master: null,
    volume: null,
    corrFilters: [],
    corrPreamp: null,
    eq: { bands: [], preampDb: 0, enabled: true },
    corr: null, // { bands:[{type,freq,gain,q}], preampDb }
    corrEnabled: true,
    volumeGain: 1,
    duck: 1, // 0-1 multiplier while the system asks us to be quiet (Android audio focus)
    // current track
    track: null, // see `open` in pieces.js, and `outline`
    normDb: null,
    voice: null, // see `makeVoice`
    pausedAt: 0,
    playing: false,
    seeking: false,
    // load bookkeeping
    pending: new Map(), // token -> track
    turn: Date.now(), // grows with every load; tells Rust which outlines are still of use
    // gapless lookahead
    next: null, // {key, track, normDb, eq}
    nextWanted: null, // {key, url, normDb, eq, asked, whole}
    nextToken: 0,
    scheduled: null, // {voice, timeout, key}
    timer: null,
  };

  function ctx() {
    if (!S.ctx) {
      S.ctx = new (window.AudioContext || window.webkitAudioContext)();
      // A hidden webview may suspend an idle context; a track that starts in a suspended one is silent.
      S.ctx.onstatechange = () => {
        if (S.ctx.state === "suspended" && S.playing) S.ctx.resume().catch(() => {});
      };
      buildGraph();
      startMeter();
    }
    return S.ctx;
  }

  function buildGraph() {
    const c = S.ctx;
    S.entry = c.createGain();
    S.master = c.createGain();
    S.volume = c.createGain();
    S.volume.gain.value = S.volumeGain * S.duck;
    S.master.connect(S.volume);
    // Meter tap: a dead-end branch, read-only, ahead of the volume fader so
    // the bars show the signal, not the fader position.
    S.analyser = c.createAnalyser();
    S.analyser.fftSize = 2048;
    S.analyser.smoothingTimeConstant = 0.36;
    S.master.connect(S.analyser);
    S.volume.connect(c.destination);
    rebuildCorrection();
  }

  // A Track being played from `offset` seconds on, with its own tone EQ and level.
  function makeVoice(track, offset, eq, normDb) {
    const c = S.ctx;
    const voice = P.voice(track, offset, { ended: onVoiceEnded, played: keepUp, fed: maybeArmGapless });
    Object.assign(voice, { filters: [], preamp: c.createGain(), norm: c.createGain() });
    voice.preamp.connect(voice.norm);
    voice.norm.connect(S.entry);
    shapeVoice(voice, eq);
    levelVoice(voice, normDb);
    return voice;
  }

  // Gives a voice its EQ; the filters are only replaced when their number changes.
  function shapeVoice(voice, { bands, preampDb, enabled }) {
    if (voice.filters.length !== bands.length || !voice.shaped) {
      voice.shaped = true;
      voice.input.disconnect();
      voice.filters.forEach((f) => f.disconnect());
      voice.filters = bands.map(() => {
        const f = S.ctx.createBiquadFilter();
        f.type = "peaking";
        return f;
      });
      [voice.input, ...voice.filters].reduce((from, to) => (from.connect(to), to)).connect(voice.preamp);
    }
    voice.filters.forEach((f, i) => {
      const b = bands[i];
      f.frequency.value = b.freq;
      f.Q.value = b.q;
      f.gain.value = enabled ? b.gain : 0;
    });
    voice.preamp.gain.value = enabled ? dbToGain(preampDb) : 1;
  }

  function levelVoice(voice, db) {
    voice.norm.gain.value = db == null ? 1 : dbToGain(db);
  }

  function dropVoice(voice) {
    P.drop(voice);
    [...voice.filters, voice.preamp, voice.norm].forEach((n) => n.disconnect());
  }

  // The next Track's EQ: its own suggestion, or (none given) whatever the sliders say. On or off is one switch for all.
  const nextEq = (n) => (n.eq ? { ...n.eq, enabled: S.eq.enabled } : S.eq);

  function rebuildCorrection() {
    const c = S.ctx;
    if (!c) return;
    S.entry.disconnect();
    S.corrFilters.forEach((f) => f.disconnect());
    if (S.corrPreamp) S.corrPreamp.disconnect();
    const p = S.corr;
    if (!p || !p.bands.length) {
      S.corrFilters = [];
      S.corrPreamp = null;
      S.entry.connect(S.master);
      return;
    }
    const fs = p.bands.map((b) => {
      const f = c.createBiquadFilter();
      f.type = b.type;
      f.frequency.value = b.freq;
      f.Q.value = b.q;
      f.gain.value = S.corrEnabled ? b.gain : 0;
      return f;
    });
    const pre = c.createGain();
    pre.gain.value = S.corrEnabled ? dbToGain(p.preampDb) : 1;
    S.entry.connect(fs[0]);
    for (let i = 0; i < fs.length - 1; i++) fs[i].connect(fs[i + 1]);
    fs[fs.length - 1].connect(pre);
    pre.connect(S.master);
    S.corrFilters = fs;
    S.corrPreamp = pre;
  }

  function peaks(buffer) {
    const data = buffer.getChannelData(0);
    const per = Math.max(1, Math.floor(data.length / WAVEFORM_BARS));
    const out = [];
    for (let bar = 0; bar < WAVEFORM_BARS; bar++) {
      const start = bar * per;
      const end = Math.min(start + per, data.length);
      let max = 0;
      for (let i = start; i < end; i++) {
        const a = Math.abs(data[i]);
        if (a > max) max = a;
      }
      out.push(max);
    }
    const loudest = Math.max(...out, 0.0001);
    return out.map((p) => p / loudest);
  }

  async function decodeWhole(track) {
    await P.decodeWhole(track);
    track.outline = peaks(track.pieces[0].buffer);
    return track;
  }

  // The waveform and exact length take reading the whole file the first time, so they come a moment later. The next
  // Track's are fetched once this one's are there.
  async function outline(track) {
    if (track.outline || track.outlining) return;
    track.outlining = true;
    try {
      track.outline = await P.outline(track, S.turn);
    } catch (_) {
      // it plays without
    }
    track.outlining = false;
    if (!track.outline) return;
    if (S.track === track) emit({ ev: "outline", duration: P.seconds(track), waveform: track.outline });
    if (S.track && S.track.outline && S.next) outline(S.next.track);
  }

  // Runs on a timer and whenever a piece has played out: a minimised webview throttles the timer.
  function keepUp() {
    if (!S.playing || !S.voice) return;
    const message = P.failure(S.voice);
    if (message) {
      handlers.stop();
      emit({ ev: "playError", message });
      return;
    }
    P.feed(S.voice);
    if (S.scheduled) P.feed(S.scheduled.voice);
    fetchNextWhenDue();
  }

  function setNorm(db) {
    S.normDb = db;
    if (S.voice) levelVoice(S.voice, db);
  }

  function position() {
    if (!S.ctx || !S.track) return 0;
    return S.playing && S.voice ? P.position(S.voice) : S.pausedAt;
  }

  function startTimer() {
    stopTimer();
    S.timer = setInterval(() => {
      if (S.playing && !S.seeking) emit({ ev: "time", t: position(), playing: true });
      keepUp();
    }, 250);
  }
  function stopTimer() {
    if (S.timer) clearInterval(S.timer);
    S.timer = null;
  }

  function cancelScheduled() {
    if (!S.scheduled) return;
    clearTimeout(S.scheduled.timeout);
    dropVoice(S.scheduled.voice);
    S.scheduled = null;
  }

  function stopVoice() {
    if (S.voice) dropVoice(S.voice);
    S.voice = null;
  }

  function onVoiceEnded(voice) {
    const current = S.voice === voice;
    dropVoice(voice);
    if (!current) return;
    if (S.scheduled) {
      // Gapless handover. Don't wait for the timeout: a minimised webview throttles it.
      clearTimeout(S.scheduled.timeout);
      promote();
      return;
    }
    stopTimer();
    S.pausedAt = P.seconds(voice.track);
    S.playing = false;
    S.voice = null;
    emit({ ev: "ended" });
  }

  function playFrom(offset) {
    const c = ctx();
    if (c.state === "suspended") c.resume();
    if (!S.track) return;
    cancelScheduled();
    stopVoice();
    S.voice = makeVoice(S.track, offset, S.eq, S.normDb);
    S.playing = true;
    startTimer();
    keepUp();
  }

  // Once the end of this Track is known and scheduled, the next one goes right behind it.
  function maybeArmGapless() {
    const n = S.next;
    const v = S.voice;
    if (!v || !v.done || v.origin === null || !n || !S.playing || S.scheduled) return;
    if (!S.nextWanted || S.nextWanted.key !== n.key) return;
    const voice = makeVoice(n.track, 0, nextEq(n), n.normDb);
    voice.origin = v.origin + v.upto;
    S.scheduled = { voice, key: n.key };
    P.feed(voice);
    // Not from `voice.origin` before that: late (it was only just decoded), it starts now and counts from there.
    S.scheduled.timeout = setTimeout(promote, Math.max(0, ((voice.origin - P.clock(S.ctx)) / n.track.rate) * 1000));
  }

  function promote() {
    const sch = S.scheduled;
    const n = S.next;
    if (!sch || !n) return;
    S.voice = sch.voice;
    S.eq = nextEq(n);
    S.normDb = n.normDb;
    S.scheduled = null;
    S.playing = true;
    startTimer();
    takeOver(n, false);
    keepUp();
  }

  // The next Track is now the current one.
  function takeOver(n, manual) {
    S.track = n.track;
    S.next = null;
    S.nextWanted = null;
    emit({ ev: "promoted", key: n.key, duration: P.seconds(n.track), waveform: n.track.outline || [], manual });
    outline(n.track);
  }

  // The next Track keeps its audio, but its level or EQ may have changed.
  function refreshNext({ normDb, eq }) {
    Object.assign(S.nextWanted, { normDb, eq });
    if (S.next) Object.assign(S.next, { normDb, eq });
    if (S.scheduled) {
      shapeVoice(S.scheduled.voice, nextEq(S.next));
      levelVoice(S.scheduled.voice, normDb);
    }
    maybeArmGapless();
  }

  function prefetch(want) {
    if (want && S.nextWanted && S.nextWanted.key === want.key && (!want.url || S.next)) {
      refreshNext(want);
      return;
    }
    ++S.nextToken;
    // Nothing to fetch it from: the Track will be loaded when its turn comes.
    S.nextWanted = want && want.url ? { ...want, asked: false } : null;
    S.next = null;
    cancelScheduled();
    return fetchNextWhenDue();
  }

  // Opening the next Track early costs little: it is only its first piece. One that has to be decoded whole takes
  // about 23 MB a minute, so that waits until the end of this one is near.
  async function fetchNextWhenDue() {
    const want = S.nextWanted;
    if (!want || want.asked) return;
    if (want.whole && !(S.track && P.seconds(S.track) - position() <= FETCH_AHEAD)) return;
    want.asked = true;
    const token = S.nextToken;
    try {
      const track = want.whole ? await decodeWhole(want.whole) : await P.open(ctx(), want.url);
      if (token !== S.nextToken) return;
      if (track.whole && !want.whole) {
        want.whole = track;
        want.asked = false;
        return fetchNextWhenDue();
      }
      S.next = { key: want.key, track, normDb: want.normDb, eq: want.eq };
      maybeArmGapless();
      if (S.track && S.track.outline) outline(track);
    } catch (_) {
      // not fatal: that transition just won't be gapless
    }
  }

  const handlers = {
    async load({ token, url }) {
      S.turn++;
      try {
        let track = await P.open(ctx(), url);
        if (track.whole) track = await decodeWhole(track);
        S.pending.set(token, track);
        emit({ ev: "loaded", token, duration: P.seconds(track), waveform: track.outline || [] });
      } catch (e) {
        emit({ ev: "loadError", token, message: String(e && e.message ? e.message : e) });
      }
    },
    start({ token, normDb, offset }) {
      const track = S.pending.get(token);
      S.pending.clear();
      if (!track) return;
      S.track = track;
      S.pausedAt = 0;
      setNorm(normDb);
      playFrom(offset || 0);
      outline(track);
    },
    // Manual skip to the track that was prefetched.
    startNext({ key, normDb }) {
      const n = S.next;
      if (!n || n.key !== key) {
        emit({ ev: "nextMiss", key });
        return;
      }
      S.next = null;
      S.nextWanted = null;
      S.eq = nextEq(n);
      S.normDb = normDb;
      S.pausedAt = 0;
      S.track = n.track;
      playFrom(0);
      takeOver(n, true);
    },
    pause() {
      if (!S.playing) return;
      cancelScheduled();
      S.pausedAt = position();
      stopVoice();
      S.playing = false;
      stopTimer();
      emit({ ev: "time", t: S.pausedAt });
    },
    resume() {
      if (!S.track || S.playing) return;
      playFrom(S.pausedAt >= P.seconds(S.track) ? 0 : S.pausedAt);
    },
    seek({ t }) {
      S.pausedAt = t;
      if (S.playing) playFrom(t);
    },
    seeking({ on }) {
      S.seeking = !!on;
    },
    stop() {
      S.pending.clear();
      cancelScheduled();
      stopVoice();
      stopTimer();
      S.playing = false;
      S.track = null;
      S.next = null;
      S.nextWanted = null;
      ++S.nextToken;
      S.pausedAt = 0;
    },
    setNext(want) {
      return prefetch(want);
    },
    setNorm({ db }) {
      setNorm(db);
    },
    setVolume({ gain }) {
      S.volumeGain = gain;
      if (S.volume && S.ctx) S.volume.gain.setTargetAtTime(gain * S.duck, S.ctx.currentTime, 0.015);
    },
    setEq({ bands, preampDb, enabled }) {
      S.eq = { bands, preampDb, enabled };
      if (S.voice) shapeVoice(S.voice, S.eq);
      if (S.scheduled) shapeVoice(S.scheduled.voice, nextEq(S.next));
    },
    setCorrection({ profile, enabled, structure }) {
      S.corr = profile;
      S.corrEnabled = enabled;
      if (!S.ctx) return;
      if (structure) {
        rebuildCorrection();
      } else {
        S.corrFilters.forEach((f, i) => {
          f.gain.value = enabled ? (profile.bands[i] ? profile.bands[i].gain : 0) : 0;
        });
        if (S.corrPreamp) S.corrPreamp.gain.value = enabled && profile ? dbToGain(profile.preampDb) : 1;
      }
    },
  };

  // Spectrum / VU meter. Drawn here, straight to the `#tq-meter` canvas the
  // player bar renders, so no per-frame traffic crosses to Rust. The canvas
  // comes and goes with the bar, so it is looked up each frame.
  const METER_BARS = 20;
  const meter = { raf: 0, drawn: 0, canvas: null, bins: null, peaks: new Float32Array(METER_BARS), levels: new Float32Array(METER_BARS) };

  const METER_EVERY_MS = 30; // about 30 frames a second, which look the same as 60 and cost half
  const METER_IDLE_MS = 250; // paused, with all bars down: only a canvas that is new or resized needs drawing

  function meterFrame(now) {
    const still = !S.playing && meter.levels.every((l) => l < 0.005) && meter.peaks.every((p) => p < 0.005);
    if (still) setTimeout(() => (meter.raf = requestAnimationFrame(meterFrame)), METER_IDLE_MS);
    else meter.raf = requestAnimationFrame(meterFrame);
    if (now - meter.drawn < METER_EVERY_MS) return;
    meter.drawn = now;
    const canvas = document.getElementById("tq-meter");
    if (!canvas || !S.analyser) return;
    const dpr = window.devicePixelRatio || 1;
    const w = Math.round(canvas.clientWidth * dpr);
    const h = Math.round(canvas.clientHeight * dpr);
    if (!w || !h) return;
    if (still && canvas === meter.canvas && canvas.width === w && canvas.height === h) return;
    meter.canvas = canvas;
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
    const an = S.analyser;
    const data = new Uint8Array(an.frequencyBinCount);
    if (S.playing) an.getByteFrequencyData(data);
    if (!meter.bins) {
      // Log-spaced bands, 40 Hz .. 16 kHz.
      const hzPerBin = S.ctx.sampleRate / an.fftSize;
      meter.bins = [];
      for (let i = 0; i <= METER_BARS; i++) {
        const hz = 40 * Math.pow(16000 / 40, i / METER_BARS);
        meter.bins.push(Math.min(data.length - 1, Math.max(1, Math.round(hz / hzPerBin))));
      }
    }
    const g = canvas.getContext("2d");
    g.clearRect(0, 0, w, h);
    const slot = w / METER_BARS;
    const segH = Math.max(2, Math.round(2.5 * dpr));
    const gap = Math.max(1, Math.round(dpr));
    const segs = Math.floor(h / (segH + gap));
    for (let i = 0; i < METER_BARS; i++) {
      const lo = meter.bins[i];
      const hi = Math.max(lo + 1, meter.bins[i + 1]);
      let sum = 0;
      for (let k = lo; k < hi; k++) sum += data[k];
      // Pink-ish tilt so the highs aren't permanently dark.
      const v = Math.min(1, (sum / (hi - lo) / 255) * (1 + i / METER_BARS * 0.6));
      // Fast attack, gentle fall.
      meter.levels[i] = v > meter.levels[i] ? v : meter.levels[i] * 0.77 + v * 0.23;
      if (meter.levels[i] >= meter.peaks[i]) meter.peaks[i] = meter.levels[i];
      else meter.peaks[i] = Math.max(0, meter.peaks[i] - 0.024);
      const lit = Math.round(meter.levels[i] * segs);
      const peakSeg = Math.min(segs - 1, Math.round(meter.peaks[i] * segs));
      const x = Math.round(i * slot + gap);
      const bw = Math.max(1, Math.round(slot - gap * 2));
      for (let s = 0; s < segs; s++) {
        const y = h - (s + 1) * (segH + gap) + gap;
        const on = s < lit;
        g.fillStyle = on ? (s > segs * 0.85 ? "#ffffff" : "#c9c9cc") : s === peakSeg && meter.peaks[i] > 0.02 ? "#f1f1f2" : "#1c1c1f";
        g.fillRect(x, y, bw, segH);
      }
    }
  }
  function startMeter() {
    if (!meter.raf) meter.raf = requestAnimationFrame(meterFrame);
  }

  window.tqEngine = {
    cmd(name, args) {
      const h = handlers[name];
      if (h) return h(args || {});
    },
    setEmitter(fn) {
      emit = fn;
    },
    position,
    // Android audio focus: another app wants to talk over us (a notification). Quieter, not paused.
    duck(factor) {
      S.duck = factor;
      if (S.volume && S.ctx) S.volume.gain.setTargetAtTime(S.volumeGain * factor, S.ctx.currentTime, 0.1);
    },
  };

  // Space plays / pauses, wherever the focus is, except where it already means something: typing in a field,
  // or pressing the control reached with Tab. A clicked button keeps the focus too, and there Space must not
  // press it again: `data-keys` (boot.js) says which way the focus got there. On a song in a list Enter plays it
  // (keys.js), so Space stays pause there too.
  const FIELDS = "textarea, select, [contenteditable], input:not([type=range]):not([type=checkbox])";
  function spaceIsOurs(e) {
    if (e.code !== "Space" || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return false;
    const el = e.target;
    if (!el || !el.closest) return true;
    if (el.closest(FIELDS)) return false;
    const pressed = "keys" in document.documentElement.dataset;
    if (pressed && el.closest("button:not([data-row-main]), a, input[type=checkbox], [role=switch], [role=option]")) return false;
    // The analysis window has a player of its own.
    return !document.querySelector(".aam");
  }
  // Left / Right seek; with Ctrl (or Cmd) they go to the previous / next song. Not while typing, and plain
  // arrows stay with a volume or EQ slider that has the focus. The seek bar is the exception: its own step
  // is a tenth of a second.
  const SEEK_SECONDS = 5;
  const HELD_EVERY_MS = 150; // a held key seeks this often, as each seek restarts the sound
  let lastSeek = 0;
  function arrowKey(e) {
    const way = e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0;
    if (!way || e.altKey || e.shiftKey || document.querySelector(".aam")) return false;
    const el = e.target;
    const skip = e.ctrlKey || e.metaKey;
    if (el && el.closest) {
      if (el.closest(FIELDS)) return false;
      if (!skip && el.closest("input[type=range]:not(.waveform__range), [role=slider]")) return false;
    }
    if (skip) {
      if (!e.repeat) emit({ ev: way < 0 ? "previous" : "next" });
    } else if (!e.repeat || e.timeStamp - lastSeek >= HELD_EVERY_MS) {
      lastSeek = e.timeStamp;
      emit({ ev: "seekBy", seconds: way * SEEK_SECONDS });
    }
    return true;
  }
  document.addEventListener("keydown", (e) => {
    if (arrowKey(e)) {
      e.preventDefault();
      e.stopPropagation(); // the seek bar would take it for the start of a drag
      return;
    }
    if (!spaceIsOurs(e)) return;
    e.preventDefault(); // no page scroll, no button press
    if (!e.repeat) emit({ ev: "toggle" });
  }, true);
  document.addEventListener("keyup", (e) => { if (spaceIsOurs(e)) e.preventDefault(); }, true);

  // Where the Rust-side protocol handler lives (see main.rs). WebKitGTK uses
  // `tq://localhost/...`; WebView2 rewrites custom schemes to http://tq.localhost, Android WebView to https://tq.localhost.
  window.tqUrl = function (path) {
    const ua = navigator.userAgent;
    // Android's page is https (dioxus.index.html), so its protocol must be https too, or the fetch is blocked as mixed content.
    return (/Android/.test(ua) ? "https://tq.localhost" : /Windows/.test(ua) ? "http://tq.localhost" : "tq://localhost") + path;
  };
})();
