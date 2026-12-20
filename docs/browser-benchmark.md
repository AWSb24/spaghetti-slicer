# Browser memory benchmark (F8)

Acceptance of UI-G08 asks for a large model that slices in the browser
without exceeding the tab's memory budget. It needs a browser, so it is done by
hand. On the desktop the text is about 1 % of the peak (see
`docs/ui-engine-interface.md`, U8); this checks whether the browser agrees.

## Build the two versions

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version "$(cargo metadata --format-version 1 --locked | jq -r '.packages[] | select(.name == "wasm-bindgen") | .version')" --locked

git checkout main                              && bash tools/build-web.sh && cp -r target/web /tmp/web-before
git checkout feature/stream-with-thumbnails    && bash tools/build-web.sh && cp -r target/web /tmp/web-after
```

## Run and measure

For each of the two directories:

```sh
SPAGHETTI_WEB_DIR=/tmp/web-before cargo run --release -p slicer-server   # then /tmp/web-after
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

## What to report

A table of page and worker peaks (MB), before and after, per model, and
whether the UI stayed responsive (progress bar moving, cancel working). On the
desktop the text was 2.5 MB of 103 MB (Benchy) and 3.4 MB of 286 MB (Tiny
Penguin Keychain); a difference far from that would be worth a closer look.
