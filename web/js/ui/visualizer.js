// Shows the conversion as it happens, drawn from the server's real data. The server is quick, so what
// arrives is queued here and every stage stays long enough to be seen.
import { $, COLORS } from './dom.js';

const COLUMNS = 900, BINS = 440;
const PER = 5, LOW_MIDI = 33;          // the pictures have 5 rows per semitone, from A1
const CURVE = 84;                      // height of the learning curve under the picture
const LATEST = 2300;                   // ms the queue may still take once the server is done, at normal speed
const SLOW = 2;                        // how many times longer everything stays on screen
const still = matchMedia('(prefers-reduced-motion: reduce)');

// white paper to dark ink, through blue, as the pixels of an ImageData
const INK = Uint32Array.from({ length: 256 }, (_, i) => {
  const v = i / 255;
  const [a, b, k] = v < 0.5 ? [[255, 255, 255], [96, 150, 230], v * 2] : [[96, 150, 230], [20, 40, 96], v * 2 - 1];
  const [red, green, blue] = a.map((c, j) => Math.round(c + (b[j] - c) * k));
  return (255 << 24 | blue << 16 | green << 8 | red) >>> 0;
});

let running = false, dirty, box = { width: 0, height: 0 };
let stage, queues, due, spreadEnd, stageEnd, pace, began, finished, deadline;
let steps, picture, before, changed, faint, best, extra, curve, caption;

const say = text => { caption = text; };
const rowOf = pitch => 1 - (pitch - LOW_MIDI) * PER / BINS;
const startCurve = name => { curve = { name, points: [] }; };

/** Starts a new picture, which fades in over the last one. */
function newPicture() {
  before = picture;
  picture = Object.assign(document.createElement('canvas'), { width: COLUMNS, height: BINS });
  changed = performance.now();
}

function ink({ values, left, width, rows }) {
  if (!width || values.length < width * rows) return;
  const image = new ImageData(width, rows), pixels = new Uint32Array(image.data.buffer);
  for (let x = 0, i = 0; x < width; x++) {
    for (let at = (rows - 1) * width + x; at >= 0; at -= width) pixels[at] = INK[values[i++]];
  }
  picture.getContext('2d').putImageData(image, left, BINS - rows);
}

const keepBest = event => { if (!best || event.score > best.score) best = { ...event, at: performance.now() }; };

/** In the order they are shown. A stage's events are spread over `spread` ms and it lasts `hold` ms or more. */
const STAGES = [
  {
    hold: 800, spread: 0,
    enter: newPicture,
    show({ values }) {
      const g = picture.getContext('2d');
      g.fillStyle = COLORS[1];
      values.forEach((v, x) => {
        const tall = Math.max(1, BINS * v / 255);
        g.fillRect(x, (BINS - tall) / 2, 1, tall);
      });
      say('The original sound');
    },
  },
  {
    hold: 1000, spread: 400,
    enter: newPicture,
    show(event) {
      ink(event);
      say('How strong each pitch is, moment by moment');
    },
  },
  {
    hold: 1400, spread: 1200,
    enter() { newPicture(); startCurve('Sound explained by notes'); },
    show(event) {
      const { round, rounds, explained } = event;
      ink(event);
      curve.points.push([rounds > 1 ? Math.log2(round) / Math.log2(rounds) : 1, explained]);
      say(`Round ${round} of ${rounds}: working out which notes were played. They explain ${explained}% of the sound`);
    },
  },
  {
    hold: 1000, spread: 800,
    enter() { startCurve('Best tune so far'); },
    show(event) {
      faint = [...faint.slice(-11), event.notes];
      keepBest(event);
      curve.points.push([event.done / event.total, best.score]);
      say(`${event.found.toLocaleString()} readings of the tune compared. Red is the best so far`);
    },
  },
  {
    hold: 1700, spread: 700,
    enter() { startCurve('Best match in Desmos'); faint = []; best = null; },
    show(event) {
      keepBest(event);
      curve.points.push([event.done / event.total, best.score]);
      say(`Playing try ${event.done} of ${event.total} the way Desmos would. Red is the graph that sounds closest`);
    },
  },
  {
    hold: 1000, spread: 700,
    enter() { startCurve('Match with harmony'); },
    show({ lines, done, total, score }) {
      extra = lines.slice(1).map(line => line.map(([a, b, height]) => [a * 100, b * 100, height]));
      curve.points.push([done / total, score]);
      say(`Adding harmony: try ${done} of ${total}, with ${lines.length} lines`);
    },
  },
];
const NAMES = ['wave', 'spectrum', 'round', 'reading', 'played', 'harmony'];

/** Queues one message from the server. */
export function watch(message) {
  if (message.type === 'song') steps = message.steps;
  const name = message.type === 'picture' ? ['spectrum', 'round'][message.kind] : message.type;
  const at = NAMES.indexOf(name);
  if (!running || at < 0 || at < stage) return;      // too late to show
  queues[at].push(message);
}

function enter(next, now) {
  if (stage < 0) {
    began = now;
    $('visualBox').hidden = false;
    $('working').scrollIntoView({ block: 'end', behavior: still.matches ? 'auto' : 'smooth' });
  }
  stage = next;
  spreadEnd = now + STAGES[stage].spread * pace;
  stageEnd = now + STAGES[stage].hold * pace;
  STAGES[stage].enter();
}

/** Shows what is due by now. */
function advance(now) {
  if (stage < 0 || (!queues[stage].length && now >= stageEnd)) {
    const next = queues.findIndex(queue => queue.length);
    if (next < 0) return finished?.();
    enter(next, now);
    showNext(now);
  }
  while (queues[stage].length && now >= due) showNext(now);
}

function showNext(now) {
  STAGES[stage].show(queues[stage].shift());
  due = now + Math.max(0, spreadEnd - now) / (queues[stage].length + 1);
  dirty = true;
}

function frame() {
  if (!running) return;
  requestAnimationFrame(frame);
  const now = performance.now();
  advance(now);
  const moving = !still.matches && (now - changed < 700 * pace || (best?.lead && now - best.at < 900 * pace));
  if (!running || stage < 0 || !(dirty || moving)) return;
  dirty = moving;       // one more after the last move, to land exactly
  draw(now);
}

function notesPath(g, notes, y) {
  g.beginPath();
  let end = -9;
  notes.forEach(([a, b], i) => {
    const row = y(i);
    if (a - end > 1) g.moveTo(a / steps, row);
    else g.lineTo(a / steps, row);
    g.lineTo(b / steps, row);
    end = b;
  });
}

function draw(now) {
  const canvas = $('visual'), dpr = devicePixelRatio || 1, { width, height } = box;
  if (!width) return;
  if (canvas.width !== Math.round(width * dpr) || canvas.height !== Math.round(height * dpr)) {
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
  }
  const g = canvas.getContext('2d'), top = height - CURVE;
  const ease = (since, ms) => still.matches ? 1 : 1 - (1 - Math.min(1, (now - since) / (ms * pace))) ** 3;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.fillStyle = '#fff';
  g.fillRect(0, 0, width, height);

  // once Desmos's graph takes shape, the recording steps back
  const shape = best?.lead ? ease(best.at, 900) : 0;
  const strength = best ? 0.45 - 0.3 * shape : 1, fade = ease(changed, 700);
  if (before && fade < 1) {
    g.globalAlpha = strength * (1 - fade);
    g.drawImage(before, 0, 0, width, top);
  }
  g.globalAlpha = strength * fade;
  g.drawImage(picture, 0, 0, width, top);

  const line = (notes, y, color, alpha, thick) => {
    g.save();
    g.beginPath();
    g.rect(0, 0, width, top);
    g.clip();
    g.scale(width, top);
    notesPath(g, notes, y);
    g.restore();
    g.globalAlpha = alpha;
    g.strokeStyle = color;
    g.lineWidth = thick;
    g.lineJoin = 'round';
    g.stroke();
  };
  const screenRow = height => 0.96 - height / 12 * 0.92;
  for (const notes of faint) line(notes, i => rowOf(notes[i][2]), COLORS[1], 0.18, 1.5);
  if (best) {
    const { notes, lead } = best;
    // slide every note from its real pitch to its height on the Desmos screen
    line(notes, i => rowOf(notes[i][2]) * (1 - shape) + (lead?.[i] ? screenRow(lead[i][2]) : 0) * shape, COLORS[0], 1, 2.5);
  }
  extra.forEach((notes, i) => line(notes, k => screenRow(notes[k][2]), COLORS[(i + 1) % COLORS.length], 1, 2));

  g.globalAlpha = 1;
  g.strokeStyle = '#d0d0d0';
  g.lineWidth = 1;
  g.strokeRect(0.5, top + 0.5, width - 1, CURVE - 1);
  if (curve?.points.length) {
    const values = curve.points.map(p => p[1]), low = Math.min(...values) - 2, high = Math.max(...values) + 2;
    const y = v => height - 8 - (v - low) / (high - low) * (CURVE - 38);
    g.strokeStyle = COLORS[2];
    g.lineWidth = 2;
    g.beginPath();
    curve.points.forEach(([x, v], i) => g[i ? 'lineTo' : 'moveTo'](8 + x * (width - 16), y(v)));
    g.stroke();
    const [x, v] = curve.points.at(-1);
    g.fillStyle = COLORS[2];
    g.beginPath();
    g.arc(8 + x * (width - 16), y(v), 3.5, 0, 7);
    g.fill();
    g.fillStyle = '#222';
    g.font = '13px "Segoe UI", system-ui, sans-serif';
    g.fillText(`${curve.name}: ${v.toFixed(1)}%`, 10, top + 18);
  }
  if ($('visualNote').textContent !== caption) $('visualNote').textContent = caption;
}

const resized = new ResizeObserver(([entry]) => {
  box = entry.contentRect;
  dirty = true;
});

/** Waits for the first message to show. */
export function startVisualizer() {
  stage = -1;
  pace = SLOW;
  queues = STAGES.map(() => []);
  steps = 1;
  picture = before = best = curve = finished = null;
  changed = 0;
  faint = [];
  extra = [];
  running = true;
  resized.observe($('visual'));
  requestAnimationFrame(frame);
}

/** Finishes what is still queued, in SLOW times what the whole show would take at normal speed. Resolves once it has been seen. */
export function finishVisualizer() {
  const now = performance.now(), shown = stage < 0 ? 0 : now - began;
  const latest = SLOW * (shown + LATEST) - shown;
  const left = (stage < 0 ? 0 : Math.max(0, stageEnd - now) / pace)
    + STAGES.reduce((sum, { hold }, i) => sum + (i > stage && queues[i].length ? hold : 0), 0);
  const was = pace;
  pace = Math.min(SLOW, latest / left);
  if (stage >= 0) {
    const rate = pace / was;
    spreadEnd = now + (spreadEnd - now) * rate;
    stageEnd = now + (stageEnd - now) * rate;
    due = now + (due - now) * rate;
  }
  return new Promise(resolve => {
    finished = resolve;
    deadline = setTimeout(resolve, latest + 200);     // frames stop in a hidden tab
  });
}

export function stopVisualizer() {
  running = false;
  clearTimeout(deadline);
  resized.disconnect();
  picture = before = best = queues = finished = null;
  faint = extra = null;
  $('visualBox').hidden = true;
}
