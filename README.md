# desmos-music-player

A web app that turns a song into a Desmos graph you can hear, played by the Desmos graphing calculator's own Hear Graph button.

![The app after converting Ode to Joy: versions to pick from, a detail slider, the graph, and the button that saves it to Desmos](docs/page.png)

Try it at <https://whydoesmygraph.wtf>.

You paste a video link or drop in any audio or video file. The server finds the tune, draws it as a line, and gives you a Desmos link with the right viewport and the audio settings in a note at the top.

## Install

You need Rust and `ffmpeg` on your PATH. It is tested with Rust 1.97 and 1.100.

Video links also need [yt-dlp](https://github.com/yt-dlp/yt-dlp) and Deno or Node.js. The Dockerfile sets all of this up.

```sh
cargo build --release
```

## Quick start

```sh
cargo run --release
```

```text
Listening on port 5002
```

Open <http://127.0.0.1:5002>, choose a file, and press Convert. Every conversion saves a public graph to Desmos, so set `DESMOS_URL` to another address while you test.

## Usage

1. Paste a video link, such as a YouTube one, choose a file, or press Examples. Set **Start at** and **Stop at** if you only want a part. The limit is 160 seconds.
2. Pick a version. One line is the tune alone, and more lines add harmony.
3. Move the Detail slider. 0% is one flat line and 100% is every note that was found.
4. Open the Desmos link and follow the note at the top of the graph. The suggested version gets its link by itself. For another version or detail, press Get Desmos link.

**Warning:** a Desmos link is a public snapshot. Nobody can edit or delete it, including you.

To enter the graph by hand, open **Do it yourself** on the page for the equations and the settings.

## How it works

Desmos's Audio Trace reads the height of a graph as pitch: `330 * 2^height` Hz, where 0 is the bottom of the screen and 1 is the top. A whole song has to fit in that one octave.

1. For a link, `yt-dlp` downloads the best audio the site has, without converting it.
2. `ffmpeg` decodes the file to uncompressed 44.1 kHz mono.
3. A Fourier transform measures 440 pitch bins, 100 times a second.
4. A non-negative fit explains each moment as a mix of notes with overtones.
5. A shortest-path search traces the tune through the notes that were just struck. It runs hundreds of times with different settings.
6. The best 24 readings are played as Desmos would play them, and the program checks how much of the tune it can find again in that sound.
7. Harmony lines are added for as long as the recording has real harmony, up to 6 lines.
8. The result becomes one `polygon` per line, which dips below the screen to rest.

It is signal processing only. There are no trained models, and the same file always gives the same graph.

The page and the server talk over one WebSocket. [PROTOCOL.md](PROTOCOL.md) describes every message.

## Findings

What live tests of Desmos showed:

- Every line plays at the same volume, so extra lines can bury the tune. One line scored highest on all five test songs.
- Lines start about a millisecond apart, so stacked copies smear.
- A gap in a function plays noise. A polygon that dips below the screen is silent.
- Audio Trace plays the full viewport, so the window has to match the song. The app uses 5 * 2^k seconds, from 0.625 to 160.

What went wrong while finding the tune, and what fixed it:

| Problem | Cause | Fix |
| --- | --- | --- |
| Soft notes went missing | Louder notes were still ringing | Follow notes as they are struck, not while they ring |
| Spikes an octave high | Overtones wobble while a note fades | Ignore faint strikes at an overtone of a recent note |
| Notes an octave too low | Both hands of the piano played the same note name | Keep the octave nearest the notes around it |
| Drops to the left hand | A low note is struck while the tune holds a longer one | Stay on the tune when a drop of more than a fifth is quieter than the held note |
| Jumps between both hands | The bass is as loud as the tune | Score a line lower for every leap of more than an octave |
| Removing spikes lowered the score | The score was graded against a reading with the same spikes | Clean the reference first, then grade |

Some things stay a best guess. A recording does not say which note is the melody, and a low note's overtones overlap the note an octave above it.

### Accuracy

The match score is the share of the tune's movement that survives in the simulated Desmos sound. Compare it only between versions of the same song.

| Song | Notes right | Match |
| --- | --- | --- |
| Clocks, 30 s of piano | 125 of 126 | 85.3% |
| Für Elise, first 15 s checked | 34 of 35 | 43.9% |
| Ode to Joy, 40 s | 62 of 62 | 51.7% |
| Jingle Bells, 23 s of the chorus | 50 of 51 | 51.6% |

### Speed

Time to convert the 40 second Ode to Joy clip:

| Version | Ran on | Time |
| --- | --- | --- |
| Python prototype | Windows PC | 123 s |
| Rust | The same PC, busy with other work | 3.1 to 4.0 s |

On the live server (Railway, 8 vCPU), these are the times from pressing Convert to getting the result, uploading included. Each song ran twice.

| Song | File | Time |
| --- | --- | --- |
| Ode to Joy, 40 s used | 22 MB | 5.8 s |
| Clocks, 30 s | 12 MB | 3.5 to 3.6 s |
| Für Elise, 30 s | 12 MB | 3.6 to 3.7 s |
| Fourth test song, 24 s | 4 MB | 1.5 to 1.7 s |

The page shows the conversion at a slower speed than it runs, so the result appears a few seconds after that. An idle server used 7 to 15 MB of memory.

The first Rust version drew the same one-line graph as the Python prototype for four test songs, character for character. The rules for bass notes came later.

## Configuration

Every setting is an environment variable.

| Variable | Default | Meaning |
| --- | --- | --- |
| `PORT` | 5002 | Port to listen on |
| `JOBS` | 1 | Conversions at the same time |
| `THREADS` | all cores | Threads per conversion |
| `MAX_UPLOAD_MB` | 500 | Largest file |
| `MAX_QUEUE` | 20 | People waiting in line |
| `MAX_ACTIVE_PER_IP` | 2 | Songs running or waiting per visitor |
| `MAX_CONVERSIONS_PER_HOUR` | 30 | Per visitor |
| `MAX_SAVES_PER_HOUR` | 30 | Desmos links per visitor |
| `TRUST_PROXY` | 1 on Railway, else 0 | Read the visitor's address from proxy headers |
| `YT_DLP` | `yt-dlp` | The yt-dlp program |
| `YOUTUBE_COOKIES` | none | The text of a cookies.txt file, for when YouTube refuses the server |
| `DESMOS_URL` | `https://www.desmos.com` | Where graphs are saved |

Uploads and downloads go to a temporary file that is deleted after the conversion, or when the visitor leaves.

The [Dockerfile](Dockerfile) builds the server and a small audio-only `ffmpeg`, and adds yt-dlp and Deno. Those two run only while a link is downloading.

Some sites, YouTube included, refuse downloads from data centers at times. The page then asks for a file instead.

`YOUTUBE_COOKIES` lets the server sign in to YouTube when that happens. Use a spare account, since YouTube can block it. Never commit the cookies.

- The server takes the 11 character video id out of the link and writes a new YouTube address. The visitor's text never reaches yt-dlp together with the cookies.
- Only cookies for youtube.com are kept, and only yt-dlp's YouTube code gets them.
- Private, members-only and paid videos are skipped.
- The cookies are in a file only while a download runs. Error messages never repeat what yt-dlp said.

## Contributing

Run the tests before you send a change. They need `ffmpeg` and port 5013.

```sh
cargo test --release
```

The tests save to a fake Desmos on your own machine. Never test against the real one, because snapshots are permanent.

## License

[MIT](LICENSE)

This project is not affiliated with Desmos Studio. Saving a graph uses the request that the calculator's Share a Snapshot button sends, which is not a documented API and could change.
