import { $ } from './ui/dom.js';
import { setUpTooltips } from './ui/tooltip.js';
import { fillForm, readForm, setUpForm } from './ui/form.js';
import { setUpExamples } from './ui/examples.js';
import { showProgress, startProgress, stopProgress } from './ui/progress.js';
import { finishVisualizer, startVisualizer, stopVisualizer, watch } from './ui/visualizer.js';
import { setUpGraph } from './ui/graph.js';
import { loadOriginal, setUpPlayers } from './ui/players.js';
import { hideResult, setUpResults, showAnswer, showOffline, showResult } from './ui/results.js';
import { setUpExport } from './ui/export.js';
import { close, connected, fetchLink, listen, open, send, upload } from './net/socket.js';

const DROPPED = 'The connection to the server was lost. Press Convert to try again.';

let job;      // the running conversion: { resolve, reject, heard, done }

const inLine = ahead => ahead > 0 ? `Waiting in line, ${ahead} ahead of you` : 'You are next in line';

function receive(message) {
  if (!job) return message.type === 'original' ? loadOriginal(message.bytes) : showAnswer(message);
  switch (message.type) {
    case 'waiting': job.heard = true; return showProgress(0, inLine(message.ahead));
    case 'progress': job.heard = true; return showProgress(message.done, message.message);
    case 'original': return loadOriginal(message.bytes);
    case 'error': return job.reject(Error(message.message));
    case 'done':
      job.done = true;
      showProgress(1, 'Done');
      return finishVisualizer().then(() => job?.resolve(message));
    default: return watch(message);
  }
}

function drop() {
  if (!job) showOffline();
  else if (!job.done) job.reject(Error(DROPPED));
}

function setBusy(busy) {
  $('go').disabled = busy;
  $('go').textContent = busy ? 'Converting' : 'Convert';
  $('cancel').hidden = !busy;
}

async function run() {
  if (job) return;
  $('problem').textContent = '';
  const input = readForm();
  if (!input) return;
  const { file, link, ...options } = input;
  setBusy(true);
  hideResult();
  startProgress();
  startVisualizer();
  try {
    const song = await new Promise((resolve, reject) => {
      const mine = job = { resolve, reject };
      const sending = link
        ? fetchLink(link, options)
        : upload(file, options, sent => { if (job === mine && !mine.heard) showProgress(sent, 'Uploading your file'); });
      sending
        .then(() => { if (job === mine && !mine.heard) showProgress(0, 'Waiting for the server'); })
        .catch(reject);
    });
    job = null;
    $('working').hidden = true;
    showResult(song);
    if (!connected()) showOffline();
  } catch (err) {
    job = null;
    close();
    hideResult();
    stopProgress('Stopped');
    $('problem').textContent = err.message;
  } finally {
    stopVisualizer();
    setBusy(false);
  }
}

function cancel() {
  if (!job) return;
  send({ type: 'cancel' });
  job.reject(Error(''));
  $('working').hidden = true;
  // the button only works again after the clean-up above
  setTimeout(() => $('go').focus());
}

listen(receive, drop);
setUpTooltips();
setUpForm({ onSource: () => { if (!connected()) open(); }, onSubmit: run });
setUpExamples(fillForm);
$('cancel').addEventListener('click', cancel);
setUpGraph();
setUpPlayers();
setUpResults();
setUpExport();
