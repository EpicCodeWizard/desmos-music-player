import { $ } from './dom.js';
import { setPlayhead } from './graph.js';

const urls = new Map();
let running = false;

function load(player, blob) {
  const old = urls.get(player);
  urls.set(player, URL.createObjectURL(blob));
  player.src = urls.get(player);
  if (old) URL.revokeObjectURL(old);
}

export const loadOriginal = bytes => load($('original'), new Blob([bytes], { type: 'audio/mp4' }));

/** The header that makes 16-bit mono samples a WAV file. */
function wavHeader(size, rate) {
  const view = new DataView(new ArrayBuffer(44));
  const text = (at, s) => [...s].forEach((c, i) => view.setUint8(at + i, c.charCodeAt(0)));
  text(0, 'RIFF');
  view.setUint32(4, 36 + size, true);
  text(8, 'WAVEfmt ');
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);          // PCM
  view.setUint16(22, 1, true);          // channels
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * 2, true);   // bytes per second
  view.setUint16(32, 2, true);          // bytes per frame
  view.setUint16(34, 16, true);         // bits per sample
  text(36, 'data');
  view.setUint32(40, size, true);
  return view;
}

/** Swaps in a new simulated sound and carries on from the same place. */
export function loadPreview({ samples, rate }, play) {
  const player = $('preview'), at = player.currentTime, playing = !player.paused && !player.ended;
  load(player, new Blob([wavHeader(samples.length, rate), samples], { type: 'audio/wav' }));
  player.currentTime = at;
  if (play || playing) player.play().catch(() => {});
}

export function clearPlayers() {
  for (const player of [$('preview'), $('original')]) {
    player.pause();
    player.removeAttribute('src');
    player.load();
    URL.revokeObjectURL(urls.get(player));
    urls.delete(player);
  }
  setPlayhead(null);
}

function follow() {
  const player = [$('preview'), $('original')].find(p => !p.paused);
  running = !!player;
  if (!player) return;
  setPlayhead(player.currentTime, true);
  requestAnimationFrame(follow);
}

export function setUpPlayers() {
  const pair = [$('preview'), $('original')];
  pair.forEach((player, i) => {
    player.addEventListener('play', () => {
      pair[1 - i].pause();
      if (!running) follow();
    });
    player.addEventListener('seeked', () => { if (player.paused && player.currentTime) setPlayhead(player.currentTime, true); });
  });
}
