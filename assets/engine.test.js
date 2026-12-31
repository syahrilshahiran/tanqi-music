// The playback engine against a stand-in for the browser's audio: `node --test assets/engine.test.js`
// (`cargo test` runs it too). Time only moves when a test says so.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const CODE = ["pieces.js", "engine.js", "preview.js"].map((f) => fs.readFileSync(path.join(__dirname, f), "utf8")).join("\n");

const RATE = 1000; // frames a second, for round numbers

/// An engine in a world of its own. `files` maps a name to a length in seconds; any other fails to load. Files
/// named in `opaque` can't be decoded in pieces. `says`: what files say their length is, when it isn't that.
function world(files, { opaque = [], says = {} } = {}) {
  let now = 0;
  let ids = 0;
  const timers = new Map();
  const events = [];
  const fetched = []; // the files, each once in a row
  const asked = []; // pieces, as [name, first frame]
  const broken = new Set(); // can't be read any more
  const sources = [];

  class Node {
    constructor(kind) {
      Object.assign(this, { kind, to: [], gain: { value: 1, setTargetAtTime() {} }, frequency: {}, Q: {} });
    }
    connect(n) {
      this.to.push(n);
    }
    disconnect() {
      this.to = [];
    }
  }
  class Source extends Node {
    constructor() {
      super("source");
      sources.push(this);
    }
    start(at, offset = 0) {
      this.at = at;
      this.end = at + this.buffer.length / RATE - offset;
      this.offset = offset;
    }
    stop() {
      if (!this.ended) this.stopped = true;
    }
  }
  class AudioContext {
    state = "running";
    destination = new Node("out");
    close() {}
    get currentTime() {
      return now;
    }
    createGain = () => new Node("gain");
    createBiquadFilter = () => new Node("filter");
    createAnalyser = () => new Node("analyser");
    createBufferSource = () => new Source();
    sampleRate = RATE;
    // Every sample is its own place in the song, so it can be told which part a source plays.
    createBuffer = (channels, length) => {
      const data = Array.from({ length: channels }, () => new Float32Array(length));
      return { length, numberOfChannels: channels, sampleRate: RATE, getChannelData: (c) => data[c], copyToChannel: (s, c) => data[c].set(s) };
    };
    decodeAudioData = async (d) => {
      const b = this.createBuffer(1, d * RATE);
      b.copyToChannel(Float32Array.from({ length: d * RATE }, (_, i) => i), 0);
      return b;
    };
  }

  const window = { AudioContext };
  vm.runInNewContext(CODE, {
    window,
    document: { addEventListener() {}, getElementById: () => null, documentElement: { dataset: {} } },
    navigator: { userAgent: "" },
    Float32Array,
    Uint32Array,
    Uint8Array,
    requestAnimationFrame: () => 1,
    fetch: async (url) => {
      const [, name, query] = url.match(/^\/\w+\?([^&]*)&?(.*)$/);
      const route = url.match(/^\/(\w+)/)[1];
      const q = Object.fromEntries(new URLSearchParams(query));
      const answer = (more) => ({ ok: true, status: 200, ...more });
      const refuse = (status, why) => ({ ok: false, status, text: async () => why });
      if (route !== "outline" && fetched.at(-1) !== name) fetched.push(name);
      if (route === "pcm") asked.push([name, +q.from]);
      if (broken.has(name)) return refuse(500, "the drive is gone");
      if (route === "pcm" && (opaque.includes(name) || !(name in files))) return refuse(415, "can't");
      if (!(name in files)) return refuse(404, "no such file");
      if (route === "file") return answer({ arrayBuffer: async () => files[name] });
      if (route === "outline") return answer({ json: async () => ({ peaks: [files[name]], seconds: files[name] }) });
      const end = files[name] * RATE;
      const from = Math.min(+q.from, end);
      const n = Math.min(+q.frames, end - from);
      const data = new ArrayBuffer(16 + n * 4);
      const last = from + n >= end;
      new Uint32Array(data, 0, 4).set([1, n, +last, last ? end : (says[name] ?? files[name]) * RATE]);
      new Float32Array(data, 16).forEach((_, i, a) => (a[i] = from + i));
      return answer({ arrayBuffer: async () => data });
    },
    setTimeout: (f, ms) => (timers.set(++ids, { f, at: now + ms / 1000 }), ids),
    setInterval: (f, ms) => (timers.set(++ids, { f, at: now + ms / 1000, every: ms / 1000 }), ids),
    clearTimeout: (id) => timers.delete(id),
    clearInterval: (id) => timers.delete(id),
  });
  const engine = window.tqEngine;
  const previewed = [];
  window.tqPreview.setEmitter((e) => previewed.push(e));
  engine.setEmitter((e) => events.push(e));

  const settle = async () => {
    for (let i = 0; i < 20; i++) await null;
  };
  // `lateTimers`: as in a minimised window, only the audio's own events arrive on time.
  const advance = async (seconds, { lateTimers = false } = {}) => {
    const until = now + seconds;
    for (;;) {
      const due = [];
      for (const s of sources) if (s.at !== undefined && !s.stopped && !s.ended) due.push({ at: s.end, run: () => ((s.ended = true), s.onended && s.onended()) });
      if (!lateTimers) for (const [id, t] of timers) due.push({ at: t.at, run: () => (t.every ? (t.at += t.every) : timers.delete(id), t.f()) });
      const next = due.filter((d) => d.at <= until + 1e-9).sort((a, b) => a.at - b.at)[0];
      if (!next) break;
      now = Math.max(now, next.at);
      next.run();
      await settle();
    }
    now = until;
  };
  // What was scheduled of each song: which frames, and when. Pieces that touch, in time and in the song, are one.
  const runs = (list) => {
    const out = [];
    for (const s of list) {
      const first = s.buffer.getChannelData(0)[0] + Math.round(s.offset * RATE);
      const r = { voice: s.to[0], from: first, to: first + Math.round((s.end - s.at) * RATE), at: s.at, end: s.end };
      const p = out.find((o) => o.voice === r.voice && o.to === r.from && Math.abs(o.end - r.at) < 1e-9);
      if (p) Object.assign(p, { to: r.to, end: r.end });
      else out.push(r);
    }
    return out;
  };
  // What a source passes through before the shared part of the graph.
  const voice = (s) => {
    const chain = [];
    for (let n = s.voice.to[0]; n && chain.length < 40; n = n.to[0]) chain.push(n);
    const eq = [];
    while (chain[0] && chain[0].kind === "filter") eq.push(chain.shift().gain.value);
    return { eq, preamp: chain[0]?.gain.value, level: chain[1]?.gain.value };
  };
  return {
    engine,
    events,
    fetched,
    asked,
    broken,
    previewed,
    preview: async (name, args) => (window.tqPreview.cmd(name, args), settle()),
    sources,
    // Everything ever scheduled and not taken back.
    all: () => runs(sources.filter((s) => s.at !== undefined && !s.stopped)),
    advance,
    voice,
    now: () => now,
    cmd: async (name, args) => (engine.cmd(name, args), settle()),
    seen: (ev) => events.filter((e) => e.ev === ev),
    live: () => runs(sources.filter((s) => s.at !== undefined && !s.stopped && !s.ended)),
    timers,
    play: async (url, normDb = null, offset = 0) => {
      engine.cmd("load", { token: 1, url: "/file?" + url });
      await settle();
      engine.cmd("start", { token: 1, normDb, offset });
      await settle();
    },
  };
}

const eq = (...gains) => ({ bands: gains.map((gain, i) => ({ freq: 100 * (i + 1), q: 1, gain })), preampDb: 0 });
const near = (a, b, what) => assert.ok(Math.abs(a - b) < 1e-6, `${what || ""} ${a} is not ${b}`);
const FILES = { a: 100, b: 60, c: 12 };
const next = (key, more = {}) => ({ key, url: "/file?" + key, normDb: null, eq: null, ...more });

test("a track loads, plays and ends", async () => {
  const w = world(FILES);
  await w.play("a");
  assert.equal(w.seen("loaded")[0].duration, 100);
  assert.deepEqual(w.seen("outline").map((e) => [e.duration, [...e.waveform]]), [[100, [100]]]);
  await w.advance(10);
  near(w.engine.position(), 10 - 0.02);
  await w.advance(91);
  assert.equal(w.seen("ended").length, 1);
  assert.equal(w.live().length, 0);
  near(w.engine.position(), 100);
});

test("the pieces of a track are laid end to end, a little ahead of time", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.advance(1);
  const [first] = w.live();
  assert.ok(first.to >= 30 * RATE && first.to <= 45 * RATE, `scheduled up to ${first.to}`);
  await w.advance(100);
  const all = w.all();
  assert.equal(all.length, 1, "one unbroken run");
  assert.deepEqual([all[0].from, all[0].to], [0, 100 * RATE]);
  assert.equal(new Set(w.asked.map(String)).size, w.asked.length, "nothing was fetched twice");
});

test("a minimised window, where only the audio's own events arrive, plays on without a break", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.advance(101, { lateTimers: true });
  assert.equal(w.all().length, 1);
  assert.equal(w.seen("ended").length, 1);
});

test("a file that can't be loaded says why", async () => {
  const w = world(FILES);
  await w.cmd("load", { token: 7, url: "/file?gone" });
  assert.deepEqual(w.seen("loadError").map((e) => [e.token, e.message]), [[7, "no such file"]]);
});

for (const lateTimers of [false, true]) {
  for (const opaque of [[], ["a"], ["b"], ["a", "b"]]) {
    test(`the next track starts exactly where this one ends${lateTimers ? ", also in a minimised window" : ""}${opaque.length ? `, with ${opaque} decoded whole` : ""}`, async () => {
      const w = world(FILES, { opaque });
      await w.play("a", null, 40);
      await w.cmd("setNext", next("b"));
      // The timer is what notices that a file to be decoded whole is due.
      await w.advance(40);
      await w.advance(25, { lateTimers });
      const [a, b] = w.all();
      assert.deepEqual([a.from, a.to, b.from], [40 * RATE, 100 * RATE, 0]);
      near(a.end, b.at, "join");
      assert.deepEqual(w.seen("promoted").map((e) => [e.key, e.duration]), [["b", 60]]);
      near(w.engine.position(), w.now() - b.at);
      assert.equal(w.seen("ended").length, 0);
    });
  }
}

test("a file that is wrong about its length still joins on at its real end", async () => {
  for (const said of [50, 200]) {
    const w = world(FILES, { says: { a: said } });
    await w.play("a");
    assert.equal(w.seen("loaded")[0].duration, said);
    assert.equal(w.seen("outline")[0].duration, 100);
    await w.cmd("setNext", next("b"));
    await w.advance(102);
    const [a, b] = w.all();
    assert.equal(a.to, 100 * RATE);
    near(a.end, b.at, "join");
  }
});

test("a string of short tracks plays through", async () => {
  const w = world({ x: 1, y: 0.5, z: 3 });
  await w.play("x");
  for (const key of ["y", "z"]) {
    await w.cmd("setNext", next(key));
    for (let i = 0; i < 40 && w.seen("promoted").at(-1)?.key !== key; i++) await w.advance(0.1);
  }
  const all = w.all();
  assert.equal(all.length, 3);
  near(all[0].end, all[1].at);
  near(all[1].end, all[2].at);
});

test("each track keeps its own level and EQ across the join", async () => {
  const w = world(FILES);
  await w.cmd("setEq", { ...eq(3, 3), enabled: true });
  await w.play("a", -20, 80);
  await w.cmd("setNext", next("b", { normDb: 0, eq: eq(-6, 0, 2) }));
  const [a, b] = w.live();
  near(w.voice(a).level, 0.1);
  assert.deepEqual(w.voice(a).eq, [3, 3]);
  near(w.voice(b).level, 1);
  assert.deepEqual(w.voice(b).eq, [-6, 0, 2]);
  await w.advance(21);
  // Seeking builds the voice again: it must still be b's.
  await w.cmd("seek", { t: 5 });
  assert.deepEqual(w.voice(w.live()[0]), { eq: [-6, 0, 2], preamp: 1, level: 1 });
});

test("the EQ switch and sliders reach a next track that is already waiting", async () => {
  const w = world(FILES);
  await w.cmd("setEq", { ...eq(3), enabled: true });
  await w.play("a", null, 80);
  await w.cmd("setNext", next("b", { eq: eq(5) }));
  const b = w.live()[1];
  await w.cmd("setEq", { ...eq(3), enabled: false });
  assert.deepEqual(w.voice(b).eq, [0]);
  await w.cmd("setEq", { ...eq(1), enabled: true });
  assert.deepEqual(w.voice(b).eq, [5], "it has a suggestion of its own");
  await w.cmd("setNext", { key: "b", url: "", normDb: null, eq: null });
  assert.deepEqual(w.voice(b).eq, [1], "the sliders were set by hand");
  assert.deepEqual(w.fetched, ["a", "b"], "and it was not fetched again");
});

test("pausing near the join holds the next track back", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.cmd("setNext", next("b"));
  await w.advance(99);
  await w.cmd("pause");
  const asked = w.asked.length;
  await w.advance(50);
  assert.equal(w.live().length, 0);
  assert.equal(w.seen("promoted").length, 0);
  await w.cmd("resume");
  const [a, b] = w.live();
  assert.equal(a.from, (99 - 0.02) * RATE);
  near(a.end, b.at, "join");
  assert.equal(w.asked.length, asked, "what is needed was still here");
});

test("a small step back or forward plays at once, a jump after fetching what is there", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.advance(40);
  for (const t of [35, 45, 0]) {
    w.engine.cmd("seek", { t });
    assert.equal(w.live()[0].from, t * RATE, "without waiting for anything");
  }
  w.engine.cmd("seek", { t: 90 });
  assert.equal(w.live().length, 0);
  near(w.engine.position(), 90);
  await w.advance(0);
  await w.cmd("seeking", { on: false });
  assert.deepEqual([w.live()[0].from, w.live()[0].to], [90 * RATE, 100 * RATE]);
});

test("jumping about leaves only the last place playing", async () => {
  const w = world(FILES);
  await w.play("a");
  for (const t of [80, 20]) w.engine.cmd("seek", { t });
  await w.cmd("seek", { t: 60 });
  await w.advance(1);
  const live = w.live();
  assert.equal(live.length, 1);
  near(w.engine.position(), 61 - 0.02);
});

test("only the audio around the current place is kept", async () => {
  const w = world({ long: 7200 });
  await w.play("long");
  let most = 0;
  for (let i = 0; i < 60; i++) {
    await w.advance(10);
    most = Math.max(most, w.live().reduce((n, r) => n + r.to - r.from, 0));
  }
  assert.ok(most <= 45 * RATE, `${most / RATE} s at once`);
  // Going back further than what is kept has to ask again.
  const asked = w.asked.length;
  await w.cmd("seek", { t: 300 });
  assert.ok(w.asked.length > asked);
});

test("changing Repeat, which lets the next track go and asks again, stays gapless", async () => {
  const w = world(FILES);
  await w.play("a", null, 80);
  await w.cmd("setNext", next("b"));
  await w.cmd("setNext", null);
  assert.equal(w.live().length, 1);
  await w.cmd("setNext", next("b"));
  await w.advance(21);
  assert.equal(w.seen("promoted").length, 1);
});

test("a next track that can't be loaded lets this one end normally", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.cmd("setNext", next("gone"));
  await w.advance(101);
  assert.equal(w.seen("ended").length, 1);
  await w.cmd("startNext", { key: "gone", normDb: null });
  assert.deepEqual(w.seen("nextMiss").map((e) => e.key), ["gone"]);
});

test("a next track that has to be decoded whole waits until this one is nearly over", async () => {
  const w = world(FILES, { opaque: ["b"] });
  await w.play("a");
  await w.cmd("setNext", next("b"));
  const whole = () => w.sources.length && w.fetched.filter((f) => f === "b").length;
  await w.advance(50);
  assert.equal(whole(), 1, "only found out that it does");
  await w.cmd("seek", { t: 80 });
  await w.advance(21);
  assert.equal(w.seen("promoted").length, 1);
});

test("a drive that comes back in time is never heard", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.advance(20);
  w.broken.add("a");
  await w.advance(20);
  w.broken.clear();
  await w.advance(61);
  assert.equal(w.all().length, 1);
  assert.equal(w.seen("ended").length, 1);
  assert.equal(w.seen("playError").length, 0);
});

test("a drive that stays away ends the track with the reason, after what was already read", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.advance(20);
  w.broken.add("a");
  await w.advance(25);
  assert.equal(w.seen("playError").length, 0);
  await w.advance(30);
  assert.deepEqual(w.seen("playError").map((e) => e.message), ["the drive is gone"]);
  assert.equal(w.live().length + w.seen("ended").length, 0);
});

test("Next uses the opened track at once, with its own EQ, and leaves nothing playing behind", async () => {
  const w = world(FILES);
  await w.play("a");
  await w.cmd("setNext", next("b", { eq: eq(4), normDb: -20 }));
  w.engine.cmd("startNext", { key: "b", normDb: -20 });
  assert.equal(w.live().length, 1);
  assert.deepEqual(w.voice(w.live()[0]).eq, [4]);
  near(w.voice(w.live()[0]).level, 0.1);
  assert.equal(w.seen("promoted")[0].manual, true);
  assert.deepEqual([...w.seen("promoted")[0].waveform], [60], "its waveform was there too");
  await w.advance(61);
  assert.equal(w.seen("ended").length, 1, "and it does not follow itself");
});

test("stopping drops everything, also what is still loading", async () => {
  const w = world(FILES);
  await w.play("a");
  w.engine.cmd("setNext", next("b"));
  await w.cmd("stop");
  await w.advance(200);
  assert.equal(w.live().length, 0);
  assert.equal(w.seen("promoted").length + w.seen("ended").length, 0);
});

test("the analysis window's preview plays in pieces too, pauses, jumps and ends", async () => {
  for (const opaque of [[], ["a"]]) {
    const w = world(FILES, { opaque, says: { a: 90 } });
    const said = (ev) => w.previewed.filter((e) => e.ev === ev);
    await w.preview("open");
    await w.preview("load", { url: "/file?a" });
    const lengths = [...said("loaded"), ...said("duration")].map((e) => e.duration);
    assert.equal(lengths.at(-1), 100, "the exact length in the end");
    await w.preview("play", { offset: 0 });
    await w.advance(10);
    await w.preview("pause");
    near(said("state").at(-1).t, 10 - 0.02);
    assert.equal(w.live().length, 0);
    await w.preview("play", { offset: 10 });
    await w.advance(5);
    if (!opaque.length) assert.ok(w.live()[0].to <= 55 * RATE, "not all of it at once");
    await w.preview("seek", { t: 60 });
    await w.advance(41);
    const last = w.all().at(-1);
    assert.deepEqual([last.from, last.to], [60 * RATE, 100 * RATE]);
    assert.deepEqual(said("ended").map((e) => e.duration), [100]);
  }
});

test("closing the analysis window while it loads leaves nothing behind", async () => {
  const w = world(FILES);
  w.preview("load", { url: "/file?a" });
  await w.preview("close");
  await w.preview("play", { offset: 0 });
  await w.advance(5);
  assert.equal(w.previewed.length + w.live().length, 0);
});

test("a preview whose file goes away says so once what was read has played", async () => {
  const w = world(FILES);
  await w.preview("load", { url: "/file?a" });
  await w.preview("play", { offset: 0 });
  w.broken.add("a");
  await w.advance(60);
  assert.deepEqual(w.previewed.filter((e) => e.ev === "error").map((e) => e.message), ["the drive is gone"]);
});
