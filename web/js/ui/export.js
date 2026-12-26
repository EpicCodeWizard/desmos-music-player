import { $, el } from './dom.js';
import { bookmarkletLink } from '../export/link.js';
import { connected, send } from '../net/socket.js';

let graph;                  // the server's equations and settings for the shown graph
const links = new Map();    // saved graphs, so none is saved twice
let shown, wanted;          // the graph on screen: its key, and how to ask for it
let saving = null;          // the key of the graph being saved

function say(button, text, bad = false) {
  const note = button.closest('.buttons').nextElementSibling;
  note.textContent = text;
  note.classList.toggle('bad', bad);
}

/** Allows copying only while the equations here are the ones on screen. */
export function setCopies(ready, next) {
  if (next) {
    graph = next;
    showSettings();
  }
  for (const id of ['copySong', 'copyText']) {
    $(id).disabled = !ready;
    if (!ready) say($(id), '');
  }
}

function showSettings() {
  const { window, speed, volume } = graph;
  const rows = [
    ['x-axis', `-${window} to 0`],
    ['y-axis', '0 to 1'],
    ['Audio Trace speed', speed],
    ['Audio Trace volume', `${Math.round(volume * 100)}%`],
    ['Line to play', 'The top one'],
  ];
  $('settings').replaceChildren(...rows.map(([name, value]) =>
    el('div', {}, el('dt', { textContent: name }), el('dd', { textContent: value }))));
}

function drawSave() {
  const url = links.get(shown);
  $('saveBox').hidden = !!url;
  $('linkBox').hidden = !url;
  $('save').disabled = saving !== null || !connected();
  $('save').textContent = saving === null ? 'Get Desmos link' : 'Saving to Desmos';
  if (!url) return;
  $('link').textContent = $('link').href = $('openLink').href = url;
}

/** Shows the link of this graph, or the button that makes one. */
export function showSave(key, request) {
  if (key !== shown) {
    say($('save'), '');
    say($('copyLink'), '');
  }
  shown = key;
  wanted = request;
  drawSave();
}

function save() {
  if (saving !== null || links.has(shown)) return;
  saving = shown;
  say($('save'), '');
  send({ type: 'save', ...wanted });
  drawSave();
}

export function showSaved(url) {
  if (saving === null) return;
  if (!/^https:\/\/www\.desmos\.com\/calculator\/\w+$/.test(url)) return showSaveFailed('Desmos did not give a link. Try again.');
  links.set(saving, url);
  if (saving !== shown) say($('save'), 'The link you asked for is ready. Go back to that version and detail to see it.');
  saving = null;
  drawSave();
  // the disabled button lost the focus
  if (links.has(shown) && document.activeElement === document.body) $('openLink').focus({ preventScroll: true });
}

export function showSaveFailed(message) {
  if (saving === null) return drawSave();
  saving = null;
  drawSave();
  say($('save'), message, true);
}

export function clearExport() {
  graph = saving = null;
  shown = undefined;
  links.clear();
  $('settings').replaceChildren();
}

async function copy(button, getText, done) {
  try {
    const text = getText();
    await navigator.clipboard.writeText(text).catch(() => copyOldWay(text));
    say(button, done);
  } catch (err) {
    say(button, err.message, true);
  }
}

// for pages without clipboard access, such as plain http
function copyOldWay(text) {
  const back = document.activeElement, box = el('textarea', { value: text, className: 'hidden-input' });
  document.body.append(box);
  box.select();
  const ok = document.execCommand('copy');
  box.remove();
  back?.focus();
  if (!ok) throw Error('Your browser blocked copying. Allow the clipboard for this page, then try again.');
}

async function loadBookmark() {
  if ($('bookmark').getAttribute('href') !== '#') return;
  try {
    $('bookmark').href = await bookmarkletLink();
    say($('bookmark'), '');
  } catch {
    say($('bookmark'), 'The bookmark could not be loaded. Close and open this part to try again.', true);
  }
}

export function setUpExport() {
  $('save').addEventListener('click', save);
  $('copyLink').addEventListener('click', e => copy(e.currentTarget, () => links.get(shown), 'Link copied.'));
  $('copySong').addEventListener('click', e => copy(e.currentTarget, () => graph.song, 'Song copied. Now open Desmos and click the bookmark.'));
  $('copyText').addEventListener('click', e => copy(e.currentTarget, () => graph.text, 'Equations copied.'));

  $('bookmarkBox').addEventListener('toggle', loadBookmark);
  $('bookmark').addEventListener('click', e => {
    e.preventDefault();
    say($('bookmark'), 'Drag it to your bookmarks bar. Then click it there while Desmos is open.');
  });
  $('copyBookmark').addEventListener('click', e => copy(e.currentTarget, () => {
    if (!$('bookmark').href.startsWith('javascript:')) throw Error('The bookmark is not loaded yet. Try again in a moment.');
    return $('bookmark').href;
  }, 'Copied. Make a new bookmark and paste this as its address.'));
}
