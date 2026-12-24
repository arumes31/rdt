'use strict';

// Live deployments: the server pushes what changes. When that does not work, the page asks for the list
// every few seconds instead.
// Classic scripts loaded in order by index.html: they share one global scope.

const ASK_EVERY = 3000;
const FIRST_MESSAGE = 10000; // A proxy that collects the answer would never show one.
const STREAM_SILENT = 45000; // The server gives a sign of life every 15 seconds.
const STREAM_AGAIN = 60000;

let livePushed = false;
const liveNote = () => (livePushed ? 'live' : 'refreshed every 3 seconds');

// How long the current step has been running, or ran until the last report.
const inStep = (d) => (d.status === 'Running' && !d.rebootPending ? Date.now() / 1000 : d.lastSeen) - (d.stepStarted || d.started);
// `usual` is there when enough runs of this sequence, model and step are known. The server sets the limit.
const isSlow = (d) => Boolean(d.usual) && d.status === 'Running' && !d.rebootPending && inStep(d) > d.usual.limit;
// Whole minutes: the work queue must not be drawn again every few seconds.
const slowText = (d) => `Runs for ${stepDuration(inStep(d) - (inStep(d) % 60))}, usually ${stepDuration(d.usual.seconds)} (${plural(d.usual.runs, 'run')} on this model)`;

// Hands each server-sent event to `message` until the stream ends. EventSource could not send the token.
async function readStream(path, signal, message) {
  const end = new AbortController();
  let timer;
  const expect = (time) => {
    clearTimeout(timer);
    timer = setTimeout(() => end.abort(), time);
  };
  expect(FIRST_MESSAGE);
  try {
    const response = await request(path, { signal: AbortSignal.any([signal, end.signal]), headers: { Accept: 'text/event-stream' } });
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let text = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      expect(STREAM_SILENT);
      const parts = (text + decoder.decode(value, { stream: true })).split('\n\n');
      text = parts.pop();
      for (const part of parts) {
        const data = part.split('\n').filter((line) => line.startsWith('data:')).map((line) => line.slice(5)).join('\n');
        if (data) message(JSON.parse(data));
      }
    }
  } finally {
    clearTimeout(timer);
    end.abort();
  }
}

// Calls `draw(runsChanged)` after every change and every few seconds until another page opens.
// `state.live` holds the deployments, `finishSummaries` the kept runs.
async function watchDeployments(draw, fail) {
  const page = pageLoad.signal;
  const known = new Map();
  let failures = 0;
  let locked = false;

  function show(runsChanged = false) {
    if (page.aborted) return;
    state.live = [...known.values()].sort((a, b) => b.lastSeen - a.lastSeen || compareValues(a.id, b.id));
    fail('');
    draw(runsChanged);
    updateTree();
  }

  let listed = false;
  async function loadSummaries() {
    const summaries = await api('/api/finish', { signal: AbortSignal.timeout(15000) });
    if (page.aborted) return false;
    const changed = !listed || JSON.stringify(summaries) !== JSON.stringify(finishSummaries);
    setFinishSummaries(summaries);
    listed = true;
    return changed;
  }

  let finished;
  let asked = 0;
  async function ask() {
    const list = await api('/api/monitoring', { signal: AbortSignal.timeout(15000) });
    if (page.aborted) return;
    known.clear();
    list.forEach((d) => known.set(d.id, d));
    // A summary arrives just after its deployment ends: list them again then, every fifth time
    // while a deployment that ended in the last two minutes has none yet, and every twentieth
    // time anyway (a summary can arrive while its last progress report was lost).
    const ended = list.filter((d) => d.status !== 'Running').length;
    const waiting = list.some((d) => d.authenticated && d.status !== 'Running' && Date.now() / 1000 - d.lastSeen < 120 && !finishByUid.has(d.id));
    let changed = false;
    if (ended !== finished || ++asked % (waiting ? 5 : 20) === 0) {
      changed = await loadSummaries();
      finished = ended;
    }
    failures = 0;
    show(changed);
  }

  async function tryAsk() {
    try {
      await ask();
    } catch (error) {
      locked = error.status === 401; // The page is drawn again once somebody entered the token.
      if (page.aborted || locked) return;
      failures = Math.min(failures + 1, 4);
      fail(`${error.message} · Last results may be stale. Retrying in ${(ASK_EVERY / 1000) * 2 ** failures} s.`);
    }
  }

  // Returns or throws when the stream ends.
  async function follow() {
    const end = new AbortController();
    // A browser opens few connections to one server: a tab in the background gives its own back.
    document.addEventListener('visibilitychange', () => { if (document.hidden) end.abort(); }, { signal: end.signal });
    let arrived = 0;
    let loaded = null;
    let loading = false;
    async function catchUp() {
      if (loading || loaded === arrived) return;
      loading = true;
      const wanted = arrived;
      try {
        const changed = await loadSummaries();
        loaded = wanted;
        show(changed);
      } catch {
        // The next tick tries again.
      } finally {
        loading = false;
      }
    }
    // The elapsed times go on without a message.
    const tick = setInterval(() => {
      if (!livePushed || page.aborted) return;
      show();
      catchUp();
    }, ASK_EVERY);
    try {
      await readStream('/api/monitoring/stream', AbortSignal.any([page, end.signal]), (message) => {
        if (message.full) known.clear();
        message.removed.forEach((id) => known.delete(id));
        message.deployments.forEach((d) => known.set(d.id, d));
        arrived = message.summaries;
        livePushed = true;
        show();
        catchUp();
      });
    } finally {
      clearInterval(tick);
      end.abort();
      livePushed = false;
    }
  }

  livePushed = false;
  await tryAsk();
  let streamAt = 0;
  (async () => {
    while (!page.aborted && !locked) {
      if (!failures && !document.hidden && Date.now() >= streamAt) {
        const begin = Date.now();
        try {
          await follow();
        } catch (error) {
          locked = error.status === 401;
        }
        // One that worked for a while is worth another try at once, for example after a restart of the server.
        streamAt = document.hidden || Date.now() - begin > STREAM_AGAIN ? 0 : Date.now() + STREAM_AGAIN;
      } else {
        await new Promise((resolve) => { setTimeout(resolve, ASK_EVERY * 2 ** failures); });
      }
      if (!page.aborted && !locked) await tryAsk();
    }
  })();
}
