import { $ } from './dom.js';

const LONGEST = 160;
const tidy = n => String(Math.round(n * 1000) / 1000);
let byDuration = false;

/** Reads a seconds box: undefined when empty, NaN when it holds something else. */
function read(input) {
  if (input.validity.badInput) return NaN;
  return input.value === '' ? undefined : +input.value;
}

/** The part to use, or the box that is wrong and why. */
function readTimes() {
  const start = read($('start')) ?? 0, end = read($('end'));
  if (!(start >= 0)) return { box: $('start'), problem: 'Start at must be 0 or more.' };
  if (end === undefined) return { start };
  if (Number.isNaN(end)) return { box: $('end'), problem: `${byDuration ? 'Duration' : 'Stop at'} must be a number.` };
  if (byDuration && end <= 0) return { box: $('end'), problem: 'Duration must be more than 0.' };
  if (!byDuration && end <= start) return { box: $('end'), problem: `Stop at must be later than Start at (${tidy(start)}).` };
  return { start, duration: Math.min(LONGEST, byDuration ? end : end - start) };
}

function showTimes() {
  const { box, problem = '' } = readTimes();
  if ($('timeProblem').textContent !== problem) $('timeProblem').textContent = problem;
  for (const input of [$('start'), $('end')]) input.setAttribute('aria-invalid', input === box);
}

function swap() {
  const { duration, problem } = readTimes(), start = read($('start')) || 0, end = read($('end'));
  byDuration = !byDuration;
  $('endLabel').textContent = byDuration ? 'Duration' : 'Stop at';
  $('swap').textContent = byDuration ? 'Use Stop At' : 'Use Duration';
  if (problem || duration === undefined) $('end').value = '';
  else $('end').value = tidy(byDuration ? end - start : start + end);
  showTimes();
}

function showFile() {
  const file = $('file').files[0];
  $('fileName').textContent = file?.name ?? 'Choose or drop a file';
  $('fileNote').textContent = file ? 'Choose or drop another to change it' : 'Any audio or video';
}

/** Returns what the form holds, or null after pointing at what is wrong. */
export function readForm() {
  const file = $('file').files[0], link = file ? undefined : $('videoLink').value.trim();
  if (!file && !/^https?:\/\/\S+$/i.test(link)) {
    $('problem').textContent = link ? 'This is not a link. It should start with https://' : 'Paste a video link or choose a file first.';
    $('videoLink').focus();
    return null;
  }
  const { start, duration, box } = readTimes();
  if (box) {
    showTimes();
    box.focus();
    return null;
  }
  return { file, link, start, duration, keep: $('keep').value ? +$('keep').value : undefined };
}

/** Puts a link and its part in the form, in place of whatever was there. */
export function fillForm({ link, start, stop }) {
  $('videoLink').value = link;
  $('videoLink').dispatchEvent(new Event('input'));
  $('start').value = tidy(start);
  $('end').value = tidy(byDuration ? stop - start : stop);
  showTimes();
  $('go').focus();
}

export function setUpForm({ onSource, onSubmit }) {
  const changed = () => {
    showFile();
    if (!$('file').files.length) return;
    $('videoLink').value = '';
    $('problem').textContent = '';
    onSource();
  };
  $('file').addEventListener('change', changed);
  // whichever was given last is used, and the other is emptied
  $('videoLink').addEventListener('input', () => {
    if (!$('videoLink').value) return;
    $('file').value = '';
    showFile();
    $('problem').textContent = '';
    onSource();
  });
  showFile();

  // a file dropped beside the box would otherwise open in the tab
  addEventListener('dragover', e => {
    if (!e.dataTransfer.types.includes('Files')) return;
    e.preventDefault();
    $('drop').classList.add('over');
  });
  addEventListener('dragleave', e => { if (!e.relatedTarget) $('drop').classList.remove('over'); });
  addEventListener('drop', e => {
    $('drop').classList.remove('over');
    if (!e.dataTransfer.files.length) return;
    e.preventDefault();
    const one = new DataTransfer();
    one.items.add(e.dataTransfer.files[0]);
    $('file').files = one.files;
    changed();
  });

  $('swap').addEventListener('click', swap);
  $('start').addEventListener('change', showTimes);
  $('end').addEventListener('change', showTimes);
  // clears the message while typing, but waits for the full number before adding one
  for (const id of ['start', 'end']) $(id).addEventListener('input', () => { if (!readTimes().problem) showTimes(); });

  $('form').addEventListener('submit', e => {
    e.preventDefault();
    onSubmit();
  });
}
