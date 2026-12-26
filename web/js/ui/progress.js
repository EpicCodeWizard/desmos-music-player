import { $ } from './dom.js';

let began, last, waiting, lines = '';

export function startProgress() {
  began = performance.now();
  last = lines = '';
  $('log').textContent = '';
  $('working').hidden = false;
  showProgress(0, 'Connecting');
  $('working').scrollIntoView({ block: 'nearest' });
}

export function showProgress(fraction, message) {
  $('bar').value = fraction;
  $('percent').textContent = Math.round(fraction * 100) + '%';
  if (!message || message === last) return;
  last = message;
  $('stage').textContent = message;
  lines += `${((performance.now() - began) / 1000).toFixed(1).padStart(6)} s  ${message}\n`;
  waiting ??= requestAnimationFrame(writeLog);
}

// many messages can arrive between two frames
function writeLog() {
  waiting = null;
  const log = $('log');
  const following = log.scrollTop + log.clientHeight > log.scrollHeight - 30;
  log.append(lines);
  lines = '';
  if (following) log.scrollTop = log.scrollHeight;
}

export const stopProgress = message => { $('stage').textContent = message; };
