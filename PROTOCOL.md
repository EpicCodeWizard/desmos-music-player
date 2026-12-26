# WebSocket protocol (`/ws`)

One socket per page, opened when a link or a file is given. Text frames are JSON, binary frames start with a type byte.
All numbers in binary frames are little endian.

## Page to server

- `{"type":"convert","name":"song.mp3","size":123,"start":0,"duration":30,"keep":0.5}`
  then the file as binary frames of raw bytes (no type byte), in order, until `size` bytes are sent.
  `duration` and `keep` may be missing. Sending `convert` again replaces the last song.
- `{"type":"convert","link":"https://...","start":0,"duration":30,"keep":0.5}` has the server get the sound of an online video. No bytes follow.
- `{"type":"sound","version":1,"detail":70}` asks for the simulated sound and the equations.
- `{"type":"save","version":1,"detail":70}` saves that graph to Desmos as a snapshot. The server builds the graph; the page never sends one.
- `{"type":"cancel"}`

`version` is the number of lines. `detail` is 0 to 100, or missing for the automatic one.

## Server to page

- `{"type":"got","bytes":1048576}` after each 1 MiB. The page keeps at most 4 MiB unacknowledged.
- `{"type":"waiting","ahead":2}` place in the queue.
- `{"type":"progress","done":0.42,"message":"..."}`
- `{"type":"song","title":"song","seconds":39.99,"steps":3999}` once the audio is decoded, before any picture, wave or reading
- `{"type":"reading","done":1,"total":405,"found":9,"score":71.3,"notes":[[start,end,pitch],...]}` steps and MIDI pitch
- `{"type":"played","done":1,"total":24,"score":51.9,"notes":[...],"lead":[[start,end,height],...]}`
- `{"type":"harmony","done":1,"total":8,"score":20.1,"lines":[[[start,end,height],...],...]}`
- `{"type":"done","title":"song","seconds":39.99,"steps":3999,"versions":[{"lines":1,"accuracy":51.9,"best":true,"detail":79,"auto":[line,...],"levels":[101 indexes],"shapes":[[line,...],...]}]}`
- `{"type":"graph","version":1,"detail":70,"text":"equations","speed":"1/8x","volume":1,"window":40}` answers `sound`, just before its audio
- `{"type":"saved","version":1,"detail":70,"url":"https://www.desmos.com/calculator/..."}`
- `{"type":"error","for":"convert|sound|save","message":"..."}` a plain sentence for the person

Times in `lead`, `lines`, `auto` and `shapes` are seconds; in `notes` they are steps of 1/100 s. `lead` has one entry per note.

Binary:

- `1` picture: `u8 kind` (0 spectrum, 1 notes), `u8 round`, `u8 rounds`, `u8 explained %`, `u16 left`, `u16 width`, `u16 rows`, then `width * rows` bytes, one column after another, lowest pitch first. 255 is loudest (square root already applied). The full picture is 900 columns wide and 440 rows high; notes fill the lowest 330.
- `2` wave: 900 bytes, the loudness of the original sound.
- `3` original sound: an AAC `.m4a` file of the part used.
- `4` simulated sound: `u8 version`, `u8 detail`, `u32 sample rate`, then 16-bit mono samples.
- `5` long JSON: one of the messages above as UTF-8, compressed with raw deflate (`DecompressionStream('deflate-raw')`). `done` and `graph` always come this way. Unpacking takes a moment in the page, so keep the order: a `graph` belongs to the `4` right after it.
