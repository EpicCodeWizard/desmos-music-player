// Runs on desmos.com/calculator. link.js turns this file into a javascript: URL.
(() => {
  const old = document.getElementById('dsong');
  if (old) return old.remove();
  if (!window.Calc || !Calc.controller) return alert('Open desmos.com/calculator first, then click this again.');
  const ctl = Calc.controller;
  const wait = ms => new Promise(r => setTimeout(r, ms));
  const send = (type, more) => ctl.dispatch({ type, ...more });
  const until = async (ready, seconds, failure) => {
    for (let i = 0; !ready(); i++) {
      if (i > seconds * 5) throw Error(failure);
      await wait(200);
    }
  };
  const items = () => Calc.getState().expressions.list;
  let run = 0;   // lets Stop cancel a Play that is still waiting

  const box = document.createElement('div');
  box.id = 'dsong';
  box.style.cssText = 'position:fixed;right:64px;top:60px;z-index:99999;width:290px;padding:12px;background:#fff;color:#222;border:1px solid #999;border-radius:6px;box-shadow:0 2px 10px #0003;font:14px/1.4 system-ui,sans-serif';
  const msg = document.createElement('div');
  msg.setAttribute('role', 'status');
  const say = t => { msg.textContent = t; };
  const button = (label, fn) => {
    const b = document.createElement('button');
    b.textContent = label;
    b.style.cssText = 'font:inherit;margin:0 6px 8px 0;padding:5px 10px;border:1px solid #888;border-radius:4px;background:#f4f4f4;color:#222;cursor:pointer';
    b.onclick = async () => { try { await fn(); } catch (e) { say(e.message); } };
    box.append(b);
  };

  const paste = document.createElement('textarea');
  paste.placeholder = 'Paste the song here';
  paste.setAttribute('aria-label', 'Song');
  paste.style.cssText = 'display:none;box-sizing:border-box;width:100%;height:60px;margin:0 0 8px;font:12px monospace;color:#222;background:#fff;border:1px solid #999';

  function load(text) {
    let data;
    try { data = JSON.parse(text); } catch { /* reported below */ }
    const state = data && (data.state || data);
    if (!state || !state.expressions) throw Error('That is not a song. Copy the graph on the converter page, then press Import.');
    stop();
    Calc.setState(state, { allowUndo: true });
    box.dataset.volume = data.volume || '';
    say('Imported ' + (data.title || 'the song') + '. Press Play.');
  }

  // a graph opened from a link still has its volume in the note
  function volume(list) {
    const noted = list.map(e => /AUDIO SETTINGS\nSpeed: .*\nVolume: (\d+)%/.exec(e.text || '')).find(Boolean);
    return +box.dataset.volume || (noted ? noted[1] / 100 : 0.3);
  }

  async function play() {
    const mine = ++run;
    const list = items();
    const line = list.find(e => e.id === 'play') || list.find(e => /^(\\left\[f_|\\operatorname\{polygon\})/.test(e.latex || ''));
    if (!line) throw Error('No song found in this graph. Press Import first.');
    const v = Calc.graphpaperBounds.mathCoordinates;
    const k = Math.max(-3, Math.min(5, Math.round(Math.log2((v.right - v.left) / 5))));
    const ag = ctl.getAudioGraph();
    say('Waiting for Desmos to draw the curves');
    await until(() => mine !== run || ag.agNavigator.canTrace(ctl.getItemModel(line.id)), 120, 'Desmos is still drawing. Try Play again in a moment.');
    if (mine !== run) return;
    ctl.setSelectedItem(line.id);
    send('audio-trace-command', { command: 'on', fromKeypad: true });
    await until(() => mine !== run || ag.agSynthesizer.getPlaybackSupported(), 10, 'Desmos could not start audio. Click the page, then press Play again.');
    if (mine !== run) return;
    send('set-audio-trace-speed', { speed: k === 5 ? 0 : 6 - k });
    ag.agSynthesizer.setAudioVolume(volume(list));
    send('audio-trace-command', { command: 'hear-graph', fromKeypad: true });
    await until(() => mine !== run || ag.isAudioTracing(), 10, 'Desmos did not start playing. Press Play again.');
    if (mine === run) say('Playing');
  }

  function stop() {
    run++;
    send('audio-trace-command', { command: 'stop-graph', fromKeypad: true });
    say('Stopped');
  }

  button('Import', async () => {
    let text = paste.value.trim();
    if (!text) {
      try {
        text = await navigator.clipboard.readText();
      } catch {
        paste.style.display = 'block';
        paste.focus();
        throw Error('The clipboard is blocked. Paste the song into the box, then press Import.');
      }
    }
    load(text);
    paste.value = '';
    paste.style.display = 'none';
  });
  button('Play', play);
  button('Stop', stop);
  button('Close', () => box.remove());
  box.append(paste, msg);
  document.body.append(box);
  say('Copy a song on the converter page, then press Import.');
})();
