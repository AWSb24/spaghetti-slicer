# Browser benchmark: 3D view and memory (F8)

How smoothly the browser app turns its 3D view, how long it blocks the page
and how much memory it takes, measured on 1 January 2027 with
[tools/web-benchmark.mjs](../tools/web-benchmark.mjs).

**In short**

- Memory is no problem for these models: with a 41 MB STL (815,000 triangles)
  the page's process, slicing worker included, peaks at about 600 MB. The
  memory of the WebAssembly module stays at 267 MB, of at most 4 GB.
- The app's own work per frame while the view turns is 7 to 13 ms (median),
  which leaves room for 60 frames per second (16.7 ms).
- **How smooth this is on a graphics card is still not measured.** The machine
  has none; the frame rates below are software rendering, a worst case.
- Opening a file no longer freezes the page: the longest block is
  0.1 to 0.25 s (medians), before 0.8 s for a 41 MB STL and 2.8 s for an 11 MB
  project file, see
  [Opening files](#opening-files-before-and-after).
- Nor does a finished slice: the longest block around it is below 0.1 s, before
  1.1 s with the 41 MB model, see [After a slice](#after-a-slice-before-and-after).

## Opening files, before and after

Since the evening of 1 January 2027 files are read in a Web Worker, as slices
are; the page only takes over the finished model. The page blocked for at most
(medians of three runs, old and new build in turn):

| File | Triangles in the file | Before | After | Visible before | Visible after |
|---|---|---|---|---|---|
| 3DBenchy, STL, 11 MB | 225,706 | 0.36 s | 0.11 s | 0.43 s | 0.60 s |
| 3DBenchy, 17 parts, STL, 17 MB | 330,630 | 0.42 s | 0.16 s | 0.53 s | 0.71 s |
| Tiny Penguin Keychain, STL, 41 MB | 814,878 | 0.80 s | 0.15 s | 0.92 s | 0.95 s |
| Tiny Baby Axolotl, project, 8 MB | 654,186 | 2.52 s | 0.21 s | 2.56 s | 2.58 s |
| Tiny Penguin, project, 11 MB | 900,746 | 2.82 s | 0.24 s | 2.95 s | 3.07 s |

- Small files appear up to 0.2 s later than before, because the worker has to
  start first.
- About 0.1 s of the first opening was not the model: some button symbols were
  missing in the built-in fonts, so the browser drew them and the page waited
  for the pixels. The app now brings the symbol fonts (0.7 MB more to load).
- The WebAssembly memory of the page with the 41 MB model is 141 MB instead of
  267 MB; page and worker together peak at 500 MB instead of 600 MB while it
  is sliced.
- Turning the 41 MB model costs the app 7 to 8 ms per frame instead of 13 to
  15 ms (median), since it no longer works out the volume in every frame.
- A project with 23 copies of a model of 918,000 triangles (Tiny Penguin
  Keychain as 3MF, 12 MB) ended the app with "out of memory". Copies now share
  their model: it opens in 8 s, the page's process peaks at 860 MB and the
  longest block is 0.35 s (one run). Drawing 63 million vertices per frame is
  slow without a graphics card, and slicing that plate was not tried.

What the page still does itself is mostly preparing and uploading the vertices
for the graphics card.

## After a slice, before and after

Medians of three runs, old and new build in turn, in software rendering:

| File | Longest block before | After | Preview drawn before | After |
|---|---|---|---|---|
| 3DBenchy | 0.31 s | 0.05 s | 1.3 s | 2.0 s |
| 3DBenchy, 17 parts | 0.37 s | 0.06 s | 1.6 s | 2.3 s |
| Tiny Penguin Keychain | 1.10 s | 0.07 s | 2.8 s | 3.6 s |

*Preview drawn* counts from the last frame with the model until the renderer has
finished the first frame with the preview. `tools/web-benchmark.mjs` does not
print it; it was taken with a changed copy of the script.

- While a slice runs, the page draws the model again for the progress bar, and
  frames wait for the renderer. Sending the preview to it made the page wait for
  all of them. The page now asks in every frame whether the renderer has caught
  up (a WebGL fence), then sends the preview in parts of at most 10 MB and shows
  it when it is complete.
- This costs 0.7 to 0.8 s until the preview is there. The page can be used
  meanwhile; the bed is shown empty.
- Hiding a line type or choosing other colours sends the preview again. With the
  41 MB model that blocked the page for 0.24 to 1.25 s, now for less than
  0.05 s (three runs). The old preview stays until the new one is complete.
- The G-code text for the open G-code view was written by the page, 0.2 s with
  the 41 MB model. The worker now writes it with the slice. It is still written
  by the page when it is first needed later, such as when the view is opened
  after the slice.
- The preview takes 160 instead of 320 bytes per line segment on the graphics
  card, and the page's WebAssembly memory after the slice is 57, 70 and 141 MB
  instead of 99, 110 and 154 MB.
- Turning the preview is as fast as before within the spread (3.3 and 3.5 frames
  per second with the 41 MB model, one run each).
- With a graphics card the wait was probably much shorter, and so is the gain;
  neither is measured.
- Exporting a `.gcode.3mf` of the 41 MB model still blocks the page for 0.9 s,
  between frames (one run each, old and new alike).

## Results

Measured before files were read in a worker (build of pull request #49). The
rows under *Opening* and *Turning the model*, the longest frame under *Slicing*
and the memory of the page and the process are out of date, see above.

| | 3DBenchy | 3DBenchy, 17 parts | Tiny Penguin Keychain |
|---|---|---|---|
| STL file | 11 MB | 17 MB | 41 MB |
| Triangles | 225,706 | 330,630 | 814,878 |
| **Opening** | | | |
| Model visible after | 0.37 s | 0.45 s | 0.89 s |
| Longest frame (page frozen) | 0.31 s | 0.39 s | 0.79 s |
| **Turning the model** | | | |
| App's work per frame, median / 95 % | 9 / 13 ms | 10 / 16 ms | 13 / 32 ms |
| Vertices drawn per frame | 0.70 million | 1.02 million | 2.47 million |
| Frames per second, software rendering | 8.5 | 6.8 | 3.9 |
| **Slicing** | | | |
| Time in the worker | 7.7 s | 11.1 s | 13.3 s |
| Longest frame (page frozen at least) | 0.30 s | 0.42 s | 1.15 s |
| **Turning the sliced preview** | | | |
| App's work per frame, median / 95 % | 8 / 10 ms | 9 / 11 ms | 8 / 11 ms |
| Vertices drawn per frame | 1.87 million | 1.99 million | 2.56 million |
| Frames per second, software rendering | 4.3 | 4.0 | 3.5 |
| **Exporting `.gcode.3mf`** | | | |
| Longest frame | 31 ms | 26 ms | 16 ms |
| **Memory** | | | |
| WebAssembly memory of the page, model open | 81 MB | 97 MB | 267 MB |
| WebAssembly memory of the page, sliced | 117 MB | 121 MB | 267 MB |
| WebAssembly memory of the worker, peak | 56 MB | 105 MB | 186 MB |
| Process of page and worker, peak | 303 MB | 367 MB | 602 MB |

Without a model the page's process takes about 170 MB (7 MB of it
WebAssembly memory) and the empty plate turns at 20 frames per second.

For comparison, the command line program on the same machine, one run each:
2.1, 3.1 and 4.9 s and 83, 131 and 240 MB for slicing the three files, reading
and writing included. It uses all cores; the browser's worker has one thread.

## How it was measured

- Chrome for Testing 161.0.8219.4 without a window, 1600 x 900, in a Linux
  container on an Intel Core i3-10100T, drawing with SwiftShader (WebGL on the
  processor). The app is the build of the CI for pull request #49.
- Default settings, no printer chosen. The view was turned by dragging for 5 s.
- Values are medians of three runs. The machine was shared and busy, so only
  runs count in which the empty plate reached 19 frames per second. Four of 13
  runs did not: there the frame rates were up to 43 % lower and the longest
  frames up to 2.4 times as long, while memory was the same within 15 MB. In
  one of them the script failed to open the export menu; it now waits for the
  app after every click.

What the numbers do not say:

- *App's work per frame* is the time of the app's code including its WebGL
  calls, not the time the graphics card needs.
- *Longest frame* leaves out work between frames, such as unpacking the slice
  result. The script now also prints the longest task of the page, which
  counts such work.
- *Exporting* is that short because the G-code view was open: the text had
  already been written. It also leaves out the packing of the file, see
  [After a slice](#after-a-slice-before-and-after).
- WebAssembly memory never shrinks, so after the first large model the page
  keeps its size. Opening many models one after another was not measured.
- Only Chrome was measured, no Firefox or Safari and no phone or tablet.

## Measure on your own machine

Needs Node 22 or later and Chrome. Get the built app from the artifact
`web-app` of a CI run, or build it (see below), then:

```sh
node tools/web-benchmark.mjs /usr/bin/google-chrome target/web /tmp/bench corpus/3dbenchy/3dbenchy.stl
```

It prints the values, and writes them with screenshots to `/tmp/bench`. Check
the line `renderer`: it must name your graphics card. If it says SwiftShader,
the frame rates are software rendering again. Flags for Chrome go at the end;
in a container without graphics card the runs above needed
`--use-angle=swiftshader --enable-unsafe-swiftshader --no-sandbox --disable-dev-shm-usage`
(`--no-sandbox` only because the script opens nothing but this app).

## By hand: memory before and after the preview without text

Acceptance of UI-G08 asks for a large model that slices in the browser
without exceeding the tab's memory budget; the results above show that. What
the preview without text (PR #29) saved in the browser has not been measured.
On the desktop the text is about 1 % of the peak (see
`docs/ui-engine-interface.md`, U8). The steps below compare the two versions.

### With Docker (no Rust needed on the machine)

`Dockerfile.web` builds the server with the browser app (untested here: there
is no Docker on the machine this was written on, so the first build may need a
fix; the commands below are the ones in the CI that it follows).

```sh
# after: the current main
docker build -f Dockerfile.web -t slicer-web:after .
# before: main as it was before the preview without text (PR #29)
git worktree add /tmp/before 983ad75        # the merge of #28, just before #29
cp Dockerfile.web /tmp/before/ && cp .dockerignore /tmp/before/
( cd /tmp/before && docker build -f Dockerfile.web -t slicer-web:before . )

docker run --rm -p 8080:8080 -e SPAGHETTI_TOKEN=change-me slicer-web:before   # then slicer-web:after, one at a time
```

With Compose (ports 18457 and 18458 instead of 8080): `docker compose up -d
--build` builds `Dockerfile.web` and serves `http://localhost:18457/app/`
(the service `after`). For `before` make the worktree as above (at
`../spaghetti-slicer-before`), run `docker compose stop after`, then
`docker compose --profile before up -d --build before`, which serves
`http://localhost:18458/app/`. See `compose.yaml`.

Open the address and continue with "Run and measure" step 1.

### Build the two versions without Docker

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version "$(cargo metadata --format-version 1 --locked | jq -r '.packages[] | select(.name == "wasm-bindgen") | .version')" --locked

git checkout main                              && bash tools/build-web.sh && cp -r target/web /tmp/web-before
git checkout feature/stream-with-thumbnails    && bash tools/build-web.sh && cp -r target/web /tmp/web-after
```

### Run and measure

For each of the two directories:

```sh
SPAGHETTI_LISTEN=127.0.0.1:8080 SPAGHETTI_WEB_DIR=/tmp/web-before cargo run --release -p slicer-server   # then /tmp/web-after
```

1. Open `http://localhost:8080/app/` in Chrome, a fresh tab, no other tabs.
2. Open DevTools → Memory → take a heap snapshot (or Performance monitor, "JS
   heap size"); note the value before loading a model. The Web Worker has its
   own entry under "Dedicated worker" in the target list; measure it too.
3. Load `corpus/3dbenchy/3dbenchy.stl`, then `corpus/Tiny_Penguin/Tiny_Penguin_Keychain.stl`
   (40 MB STL), slice, and note the peak of the page and of the worker after
   the slice and after opening the G-code view at the bottom left.
4. In `after`, also click "Export .gcode.3mf…" and the plain G-code export and
   note the peak during the save.

### What to report

A table of page and worker peaks (MB), before and after, per model, and
whether the UI stayed responsive (progress bar moving, cancel working). On the
desktop the text was 2.5 MB of 103 MB (Benchy) and 3.4 MB of 286 MB (Tiny
Penguin Keychain); a difference far from that would be worth a closer look.
