# desmos-music-player

A web app that turns a song into a Desmos graph you can hear, played by the Desmos graphing calculator's own Hear Graph button.

![The app after converting Ode to Joy: versions to pick from, a detail slider, the graph, and the button that saves it to Desmos](docs/page.png)

Try it at <https://whydoesmygraph.wtf>.

You drop in any audio or video file. The server finds the tune, draws it as a line, and gives you a Desmos link with the right viewport and the audio settings in a note at the top.

## Install

You need Rust and `ffmpeg` on your PATH. It is tested with Rust 1.97 and 1.100.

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

Open <http://127.0.0.1:5002>, choose a file, and press Convert.

## Usage

1. Choose a file. Set **Start at** and **Stop at** if you only want a part. The limit is 160 seconds.
2. Pick a version. One line is the tune alone, and more lines add harmony.
3. Move the Detail slider. 0% is one flat line and 100% is every note that was found.
4. Press Get Desmos link, open the link, and follow the note at the top of the graph.

**Warning:** a Desmos link is a public snapshot. Nobody can edit or delete it, including you.

If you would rather not save anything, the page also has a bookmark that loads the graph into your own Desmos tab, and steps for doing it by hand.

## How it works

Desmos's Audio Trace reads the height of a graph as pitch: `330 * 2^height` Hz, where 0 is the bottom of the screen and 1 is the top. A whole song has to fit in that one octave.

1. `ffmpeg` decodes the file to 44.1 kHz mono.
2. A Fourier transform measures 440 pitch bins, 100 times a second.
3. A non-negative fit explains each moment as a mix of notes with overtones.
4. A shortest-path search traces the tune through the notes that were just struck. It runs hundreds of times with different settings.
5. The best 24 readings are played as Desmos would play them, and the program checks how much of the tune it can find again in that sound.
6. Harmony lines are added for as long as the recording has real harmony, up to 6 lines.
7. The result becomes one `polygon` per line, which dips below the screen to rest.

It is signal processing only. There are no trained models, and the same file always gives the same graph.

The page and the server talk over one WebSocket. [PROTOCOL.md](PROTOCOL.md) describes every message.

## Findings

What live tests of Desmos showed:

- Every line plays at the same volume, so extra lines can bury the tune. One line scored highest on all four test songs.
- Lines start about a millisecond apart, so stacked copies smear.
- A gap in a function plays noise. A polygon that dips below the screen is silent.
- Audio Trace plays the full viewport, so the window has to match the song. The app uses 5 * 2^k seconds, from 0.625 to 160.

What went wrong while finding the tune, and what fixed it:

| Problem | Cause | Fix |
| --- | --- | --- |
| Soft notes went missing | Louder notes were still ringing | Follow notes as they are struck, not while they ring |
| Spikes an octave high | Overtones wobble while a note fades | Ignore faint strikes at an overtone of a recent note |
| Notes an octave too low | Both hands of the piano played the same note name | Keep the octave nearest the notes around it |
| Removing spikes lowered the score | The score was graded against a reading with the same spikes | Clean the reference first, then grade |

Some things stay a best guess. A recording does not say which note is the melody, and a low note's overtones overlap the note an octave above it.

### Accuracy

The match score is the share of the tune's movement that survives in the simulated Desmos sound. Compare it only between versions of the same song.

| Song | Notes right | Match |
| --- | --- | --- |
| Clocks, 30 s of piano | 125 of 126 | 85.3% |
| Für Elise, first 15 s checked | 34 of 35 | 49.0% |
| Ode to Joy, 40 s | 62 of 62 | 51.9% |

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

The page keeps the visualizer up for about 2.5 seconds more before it shows the result. An idle server used 7 to 15 MB of memory.

The Rust version draws the same one-line graph as the Python prototype for all four test songs, character for character.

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
| `MAX_SAVES_PER_HOUR` | 10 | Desmos links per visitor |
| `TRUST_PROXY` | 1 on Railway, else 0 | Read the visitor's address from proxy headers |
| `DESMOS_URL` | `https://www.desmos.com` | Where graphs are saved |

Uploads go to a temporary file that is deleted after the conversion, or when the visitor leaves.

The [Dockerfile](Dockerfile) builds a small audio-only `ffmpeg` and the server into an image with nothing else in it.

## Contributing

Run the tests before you send a change. They need `ffmpeg` and port 5013.

```sh
cargo test --release
```

The tests save to a fake Desmos on your own machine. Never test against the real one, because snapshots are permanent.

## License

No license has been chosen yet, so all rights are reserved.

This project is not affiliated with Desmos Studio. Saving a graph uses the request that the calculator's Share a Snapshot button sends, which is not a documented API and could change.
