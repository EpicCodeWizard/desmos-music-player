// The connection to the server, as described in PROTOCOL.md.
const SLICE = 256 * 1024;
const UNREAD = 4 * 1024 * 1024;       // most bytes sent that the server has not confirmed
const RETRIES = [500, 1500, 3000];    // ms before each new try
const UNREACHABLE = 'Could not reach the server. Check your internet connection, then try again.';

let link, hear, lost;

/** onMessage gets every message, binary ones as objects too. onLost runs when a used connection drops. */
export function listen(onMessage, onLost) {
  hear = onMessage;
  lost = onLost;
}

const binary = {
  1: view => ({
    type: 'picture', kind: view.getUint8(1), round: view.getUint8(2), rounds: view.getUint8(3), explained: view.getUint8(4),
    left: view.getUint16(5, true), width: view.getUint16(7, true), rows: view.getUint16(9, true),
    values: new Uint8Array(view.buffer, 11),
  }),
  2: view => ({ type: 'wave', values: new Uint8Array(view.buffer, 1) }),
  3: view => ({ type: 'original', bytes: new Uint8Array(view.buffer, 1) }),
  4: view => ({ type: 'audio', rate: view.getUint32(3, true), samples: new Uint8Array(view.buffer, 7) }),
};

const PACKED = 5;      // JSON, compressed

/** The message in a frame, or a promise of it. */
function parse(data) {
  if (typeof data === 'string') return JSON.parse(data);
  const view = new DataView(data);
  if (view.getUint8(0) === PACKED) {
    const bytes = new Blob([new Uint8Array(data, 1)]).stream();
    return new Response(bytes.pipeThrough(new DecompressionStream('deflate-raw'))).json();
  }
  return binary[view.getUint8(0)]?.(view);
}

/** Opens one socket. Resolves to whether it worked. */
function dial(mine) {
  const ws = mine.ws = new WebSocket(`${location.protocol.replace('http', 'ws')}//${location.host}/ws`);
  ws.binaryType = 'arraybuffer';
  const take = message => {
    if (link !== mine) return;
    if (message?.type === 'got') {
      mine.got = message.bytes;
      mine.wake();
    } else if (message) hear(message);
  };
  // unpacking takes a moment, and whatever arrives meanwhile has to wait its turn
  let turn = null;
  ws.onmessage = ({ data }) => {
    const message = parse(data);
    if (!turn && !(message instanceof Promise)) return take(message);
    const mineTurn = turn = Promise.all([message, turn]).then(([ready]) => {
      if (turn === mineTurn) turn = null;
      take(ready);
    });
  };
  return new Promise(resolve => {
    ws.onclose = () => resolve(false);
    ws.onopen = () => {
      ws.onclose = () => {
        if (link !== mine) return;
        close();
        if (mine.used) lost();
      };
      resolve(true);
    };
  });
}

// a sleeping server can miss the first call
async function connect(mine) {
  for (const delay of [...RETRIES, 0]) {
    if (await dial(mine)) return true;
    if (delay) await new Promise(r => setTimeout(r, delay));
    if (link !== mine) return false;
  }
  close();
  return false;
}

/** Gets a connection ready. One that has carried a song is replaced, so its late messages cannot mix in. */
export function open() {
  if (link && !link.used) return;
  close();
  const mine = link = { ws: null, used: false, got: 0, wake() {} };
  mine.ready = connect(mine);
}

export function close() {
  const old = link;
  link = null;
  old?.ws.close();
  old?.wake();
}

export const connected = () => link?.ws.readyState === WebSocket.OPEN;

export function send(message) {
  if (connected()) link.ws.send(JSON.stringify(message));
}

/** Starts a song on a fresh connection. Gives it, or nothing if it was replaced meanwhile. */
async function begin(message) {
  open();
  const mine = link;
  if (!await mine.ready) throw Error(UNREACHABLE);
  if (link !== mine) return;
  mine.used = true;
  send({ type: 'convert', ...message });
  return mine;
}

/** Has the server get the sound of an online video. */
export const fetchLink = (address, options) => begin({ link: address, ...options });

/** Sends a file in slices, never holding more than one of them here. */
export async function upload(file, options, report) {
  const mine = await begin({ name: file.name, size: file.size, ...options });
  if (!mine) return;
  const { ws } = mine;
  const tell = sent => report(Math.max(0, sent - ws.bufferedAmount) / file.size);
  for (let sent = 0; sent < file.size;) {
    let slice;
    try {
      slice = await file.slice(sent, sent + SLICE).arrayBuffer();
    } catch {
      throw Error('The file could not be read. Choose it again.');
    }
    while (link === mine && sent + slice.byteLength - mine.got > UNREAD) await new Promise(r => { mine.wake = r; });
    if (link !== mine) return;
    ws.send(slice);
    sent += slice.byteLength;
    tell(sent);
  }
  while (link === mine && ws.bufferedAmount) {
    await new Promise(r => setTimeout(r, 100));
    tell(file.size);
  }
}
