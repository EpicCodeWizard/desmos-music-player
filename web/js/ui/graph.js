import { $, COLORS } from './dom.js';

const SECOND = 60;    // pixels, wide enough to tell the notes apart
const FOOT = 24;      // room under the axis for the seconds
let lines = [], seconds = 1, wide = 0, waiting;
let time = null;      // where the playhead is

/** Pixels across for one second. Short songs stretch to fill the box. */
const scale = () => Math.max(SECOND, (wide ||= $('plotBox').clientWidth) / seconds);

export function setGraph(newLines, newSeconds) {
  lines = newLines;
  seconds = newSeconds;
  $('plotInner').style.width = `${Math.floor(seconds * scale())}px`;
  redraw();
}

export function setPlayhead(at, follow) {
  time = at;
  if (follow && at !== null) {
    const box = $('plotBox'), x = at * scale();
    if (x < box.scrollLeft || x > box.scrollLeft + wide * 0.8) box.scrollLeft = x - wide * 0.1;
  }
  redraw();
}

/** Skips a silent start. */
export function scrollToStart() {
  const first = Math.min(...lines.flatMap(line => line.length ? [line[0][0]] : []));
  $('plotBox').scrollLeft = Number.isFinite(first) ? (first - 0.3) * scale() : 0;
}

function redraw() {
  waiting ??= requestAnimationFrame(() => {
    waiting = null;
    draw();
  });
}

// the canvas covers only the visible part, so long songs stay quick
function draw() {
  const box = $('plotBox'), canvas = $('plot'), dpr = devicePixelRatio || 1;
  const width = wide, height = canvas.clientHeight, base = height - FOOT;
  if (!width) return;
  if (canvas.width !== Math.round(width * dpr) || canvas.height !== Math.round(height * dpr)) {
    canvas.style.width = `${width}px`;
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
  }
  const g = canvas.getContext('2d'), k = scale(), left = box.scrollLeft;
  const from = left / k, to = (left + width) / k;
  const x = t => t * k - left, y = semitones => (base - 6) * (1 - semitones / 12);   // the lowest note stays clear of the axis
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.fillStyle = '#fff';
  g.fillRect(0, 0, width, height);

  const rule = (color, x0, y0, x1, y1) => {
    g.strokeStyle = color;
    g.beginPath();
    g.moveTo(x0, y0);
    g.lineTo(x1, y1);
    g.stroke();
  };
  g.lineWidth = 1;
  for (const [color, step, rows] of [['#efefef', 0.25, 1], ['#d4d4d4', 1, 4]]) {
    for (let t = Math.floor(from / step) * step; t <= to; t += step) rule(color, Math.round(x(t)) + 0.5, 0, Math.round(x(t)) + 0.5, base);
    for (let s = rows; s < 12; s += rows) rule(color, 0, Math.round(y(s)) + 0.5, width, Math.round(y(s)) + 0.5);
  }

  g.save();
  g.beginPath();
  g.rect(0, 0, width, base);
  g.clip();
  g.lineWidth = 2.5;
  g.lineJoin = 'round';
  lines.forEach((line, i) => {
    g.strokeStyle = COLORS[i % COLORS.length];
    g.beginPath();
    let last = null;
    for (const [a, b, h] of line) {
      if (b < from - 1) continue;
      if (a > to + 1) break;
      if (last === null || a - last > 0.001) {
        if (last !== null) g.lineTo(x(last), base + 9);
        g.moveTo(x(a), base + 9);
      }
      g.lineTo(x(a), y(h));
      g.lineTo(x(b), y(h));
      last = b;
    }
    if (last !== null) g.lineTo(x(last), base + 9);
    g.stroke();
  });
  g.restore();

  g.lineWidth = 1.5;
  rule('#222', 0, base, width, base);
  g.fillStyle = '#444';
  g.font = '13px "Segoe UI", system-ui, sans-serif';
  g.textAlign = 'center';
  for (let t = Math.ceil(from); t <= to; t++) {
    if (x(t) > 8 && x(t) < width - 8) g.fillText(t, x(t), height - 7);
  }
  if (time !== null) {
    g.lineWidth = 2;
    rule('#222', x(time), 0, x(time), base);
  }
}

export function setUpGraph() {
  $('plotBox').addEventListener('scroll', redraw, { passive: true });
  new ResizeObserver(([entry]) => {
    wide = entry.contentRect.width;
    if (wide) setGraph(lines, seconds);
  }).observe($('plotBox'));
}
