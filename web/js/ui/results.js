import { $, COLORS, el, plural } from './dom.js';
import { scrollToStart, setGraph } from './graph.js';
import { clearPlayers, loadPreview } from './players.js';
import { clearExport, save, setCopies, showSave, showSaved, showSaveFailed } from './export.js';
import { connected, send } from '../net/socket.js';

const REST = 200;     // ms the slider must rest before the sound is asked for
const GONE = 'This is still the sound from before. Convert again to update it.';

let song, version;
let held = '';        // which graph the sound and the copy buttons are for
let coming;           // the equations whose sound is next
let resting, slow, playNext;

const chosen = () => +$('detail').value;
const isAuto = () => chosen() === version.detail;
const linesNow = () => isAuto() ? version.auto : version.shapes[version.levels[chosen()]];

/** The shown graph as the server knows it. The automatic one has no detail. */
const request = () => ({ version: version.lines, detail: isAuto() ? undefined : chosen() });
const keyNow = () => `${version.lines}:${chosen()}`;
const keyOf = ({ version: lines, detail }) => `${lines}:${detail ?? song.versions.find(v => v.lines === lines)?.detail}`;

function sayPreview(text, bad = false) {
  clearTimeout(slow);
  $('previewNote').textContent = text;
  $('previewNote').classList.toggle('bad', bad);
}

/** Fetches the sound and equations of the shown graph. Until they are here, nothing can be copied. */
function fetchSound(delay, play = false) {
  clearTimeout(resting);
  const ready = keyNow() === held;
  playNext = play;
  setCopies(ready);
  showSave(keyNow(), request());
  if (ready || !connected()) {
    if (ready && play) $('preview').play().catch(() => {});
    return sayPreview(ready ? '' : GONE, !ready);
  }
  sayPreview('');
  resting = setTimeout(() => {
    send({ type: 'sound', ...request() });
    // only worth saying when it takes long enough to notice
    slow = setTimeout(sayPreview, 400, 'Updating the sound');
  }, delay);
}

/** Takes the server's messages about a finished song. */
export function showAnswer(message) {
  if (!song) return;
  switch (message.type) {
    case 'graph':
      coming = message;
      break;
    case 'audio':
      // the slider may have moved on since this was asked for
      if (coming && keyOf(coming) === keyNow() && held !== keyNow()) {
        held = keyNow();
        setCopies(true, coming);
        loadPreview(message, playNext);
        sayPreview('');
      }
      coming = null;
      break;
    case 'saved':
      showSaved(message.url);
      break;
    case 'error':
      if (message.for === 'save') showSaveFailed(message.message);
      else if (keyNow() !== held) sayPreview(message.message, true);
  }
}

export function showOffline() {
  $('offline').hidden = false;
  showSaveFailed('The connection was lost before Desmos answered. Convert again to get a link.');
  fetchSound(0);
}

/** Redraws everything that follows the slider, apart from the sound. */
function update() {
  const lines = linesNow();
  const notes = lines.reduce((sum, line) => sum + line.length, 0);
  $('facts').textContent = [isAuto() ? `${version.accuracy.toFixed(1)}% match` : 'Your own detail',
    plural(notes, 'note'), `${song.seconds.toFixed(1)} seconds`].join(', ');
  $('detailValue').textContent = `${chosen()}%${isAuto() ? ' (automatic)' : ''}`;
  $('detail').setAttribute('aria-valuetext', $('detailValue').textContent);
  $('detailAuto').disabled = isAuto();
  $('plot').setAttribute('aria-label', `Graph of ${plural(lines.length, 'line')} with ${plural(notes, 'note')}`);
  setGraph(lines, song.seconds);
}

function pick(next, play) {
  version = next;
  $('detail').value = version.detail;
  $('detailMark').style.setProperty('--at', version.detail / 100);
  update();
  fetchSound(0, play);
}

function versionRow(v) {
  const input = el('input', { type: 'radio', name: 'version', className: 'hidden-input', checked: v === version });
  input.addEventListener('change', () => pick(v, true));
  const strokes = el('span', { className: 'strokes' }, ...Array.from({ length: v.lines }, (_, i) => {
    const stroke = el('i');
    stroke.style.background = COLORS[i % COLORS.length];
    return stroke;
  }));
  const row = el('label', {}, input, strokes,
    el('span', { className: 'name', textContent: plural(v.lines, 'line') }), ' ',
    el('span', { className: 'match', textContent: `${v.accuracy.toFixed(1)}% match` }));
  if (v.best) row.append(' ', el('span', { className: 'best', textContent: 'Suggested' }));
  return row;
}

export function showResult(result) {
  song = result;
  $('result').hidden = false;
  $('title').textContent = song.title;
  pick(song.versions.find(v => v.best) ?? song.versions[0]);
  save();
  $('versions').replaceChildren(...song.versions.map(versionRow));
  scrollToStart();
  $('title').focus({ preventScroll: true });
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  $('result').scrollIntoView({ behavior: still ? 'auto' : 'smooth' });
}

export function hideResult() {
  $('result').hidden = $('offline').hidden = true;
  clearTimeout(resting);
  sayPreview('');
  song = version = coming = null;
  held = '';
  clearPlayers();
  clearExport();
}

export function setUpResults() {
  const moved = () => {
    update();
    fetchSound(REST);
  };
  $('detail').addEventListener('input', moved);
  $('detailAuto').addEventListener('click', () => {
    $('detail').value = version.detail;
    moved();
    $('detail').focus();
  });
}
