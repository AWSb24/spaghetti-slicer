// Measures the browser app: frames while the view turns, how long the page
// is blocked, and memory of page and slicing worker. Drives a real Chrome or
// Chromium through its DevTools protocol; needs Node 22 or later, no packages.
//
//   node tools/web-benchmark.mjs CHROME WEB_DIR OUT_DIR MODEL [CHROME_FLAG…]
//
// WEB_DIR is the built app (tools/build-web.sh, or the artifact `web-app` of
// the CI). Screenshots, the exported file and results go to OUT_DIR.
// Chrome runs without a window; on a machine with a graphics card check the
// line `renderer`: it must name that card, not SwiftShader.
//
// The positions clicked are those of the English app in a 1600 x 900 window;
// if the layout changes, the screenshots show where a click went wrong.

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const [chrome, web, out, model, ...flags] = process.argv.slice(2);
if (!model) {
  console.error("usage: node tools/web-benchmark.mjs CHROME WEB_DIR OUT_DIR MODEL [CHROME_FLAG…]");
  process.exit(2);
}
fs.mkdirSync(out, { recursive: true });
const [WIDTH, HEIGHT] = [1600, 900];
const name = path.basename(model, path.extname(model));
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const mb = (bytes) => Math.round(bytes / 1048576);
const results = { model: path.basename(model) };
const report = (key, value) => {
  results[key] = value;
  console.log(key, JSON.stringify(value));
};

// The app over HTTP, to this machine only.
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((request, response) => {
  const file = path.join(web, path.basename(request.url) || "index.html");
  fs.readFile(file, (error, content) => {
    response.writeHead(error ? 404 : 200, {
      "content-type": types[path.extname(file)] ?? "application/octet-stream",
    });
    response.end(content);
  });
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));

const profile = fs.mkdtempSync(path.join(os.tmpdir(), "web-benchmark-"));
const browser = spawn(
  chrome,
  ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run",
    `--window-size=${WIDTH},${HEIGHT}`, ...flags, "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] },
);
const address = await new Promise((done, failed) => {
  let text = "";
  browser.stderr.on("data", (data) => {
    text += data;
    const found = text.match(/ws:\/\/\S+/);
    if (found) done(found[0]);
  });
  browser.on("exit", () => failed(new Error(`the browser did not start:\n${text}`)));
});
const socket = new WebSocket(address);
await new Promise((done) => (socket.onopen = done));
let calls = 0;
const waiting = new Map();
const send = (method, params = {}, sessionId) =>
  new Promise((done, failed) => {
    waiting.set(++calls, { done, failed });
    socket.send(JSON.stringify({ id: calls, method, params, sessionId }));
  });

// In the page: every frame that draws, with its start, the time the app
// took, and the vertices drawn; every task over 50 ms, in or outside a
// frame; and the memory of the WebAssembly module.
const PAGE = `(() => {
  localStorage.setItem("setup", "done=true");
  localStorage.setItem("language", "en");
  const b = (self.bench = { frames: [], tasks: [], memory: null, draws: 0, vertices: 0 });
  new PerformanceObserver((list) => b.tasks.push(...list.getEntries().map((e) => e.duration)))
    .observe({ type: "longtask" });
  const keep = (r) => ((b.memory = r.instance.exports.memory), r);
  for (const f of ["instantiate", "instantiateStreaming"]) {
    const original = WebAssembly[f];
    WebAssembly[f] = (...x) => original.apply(WebAssembly, x).then(keep);
  }
  const next = requestAnimationFrame.bind(self);
  self.requestAnimationFrame = (f) => next((t) => {
    const [draws, vertices, start] = [b.draws, b.vertices, performance.now()];
    f(t);
    if (b.draws > draws) b.frames.push([start, performance.now() - start, b.vertices - vertices]);
  });
  for (const [f, count] of [["drawArrays", 2], ["drawElements", 1]]) {
    const original = WebGL2RenderingContext.prototype[f];
    WebGL2RenderingContext.prototype[f] = function (...x) {
      b.draws++;
      b.vertices += x[count];
      return original.apply(this, x);
    };
  }
})()`;
// In the worker: the size of its memory with every message it posts. This
// memory never shrinks, so the last size is the peak.
const WORKER = `(() => {
  let memory = null;
  for (const f of ["instantiate", "instantiateStreaming"]) {
    const original = WebAssembly[f];
    WebAssembly[f] = (...x) => original.apply(WebAssembly, x).then((r) => ((memory = r.instance.exports.memory), r));
  }
  const post = self.postMessage.bind(self);
  self.postMessage = (...x) => {
    console.debug("bench " + (memory ? memory.buffer.byteLength : 0));
    return post(...x);
  };
})()`;

const worker = { started: 0, ended: 0, peak: 0 };
socket.onmessage = async ({ data }) => {
  const message = JSON.parse(data);
  if (message.id) {
    const { done, failed } = waiting.get(message.id);
    waiting.delete(message.id);
    if (message.error) failed(new Error(message.error.message));
    else done(message.result);
    return;
  }
  const p = message.params;
  if (message.method === "Target.attachedToTarget" && p.targetInfo.type === "worker") {
    Object.assign(worker, { started: Date.now(), ended: 0, peak: 0 });
    await send("Runtime.enable", {}, p.sessionId);
    await send("Runtime.evaluate", { expression: WORKER }, p.sessionId);
    await send("Runtime.runIfWaitingForDebugger", {}, p.sessionId);
  } else if (message.method === "Target.detachedFromTarget") {
    worker.ended = Date.now();
  } else if (message.method === "Runtime.consoleAPICalled") {
    const text = p.args.map((a) => a.value).join(" ");
    if (text.startsWith("bench ")) worker.peak = Math.max(worker.peak, Number(text.slice(6)));
    else console.log("console:", text.slice(0, 200));
  } else if (message.method === "Runtime.exceptionThrown") {
    console.log("exception:", JSON.stringify(p).slice(0, 400));
  }
};

// Resident memory of the page's process, Linux only: the highest since the
// last call.
let resident = 0;
const sample = () => {
  if (process.platform !== "linux") return;
  const parents = new Map();
  for (const pid of fs.readdirSync("/proc").filter((d) => /^\d+$/.test(d))) {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      parents.set(Number(pid), Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]));
    } catch { /* gone */ }
  }
  const ours = (pid) => pid === browser.pid || (parents.has(pid) && ours(parents.get(pid)));
  for (const pid of parents.keys()) {
    try {
      if (!ours(pid) || !fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").includes("--type=renderer")) continue;
      const kb = fs.readFileSync(`/proc/${pid}/status`, "utf8").match(/VmRSS:\s+(\d+)/)[1];
      resident = Math.max(resident, Number(kb) * 1024);
    } catch { /* gone */ }
  }
};
const sampling = setInterval(sample, 250);

const { targetId } = await send("Target.createTarget", { url: "about:blank", width: WIDTH, height: HEIGHT });
const { sessionId: page } = await send("Target.attachToTarget", { targetId, flatten: true });
await send("Runtime.enable", {}, page);
await send("Page.enable", {}, page);
await send("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: true, flatten: true }, page);
await send("Page.addScriptToEvaluateOnNewDocument", { source: PAGE }, page);
await send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: path.resolve(out) });
const js = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, returnByValue: true }, page);
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
  return r.result.value;
};
const mouse = (type, x, y, buttons = 0) =>
  send("Input.dispatchMouseEvent", { type, x, y, buttons, button: type === "mouseMoved" && !buttons ? "none" : "left", clickCount: type === "mouseMoved" ? 0 : 1 }, page);
const click = async (x, y) => {
  await mouse("mouseMoved", x, y);
  await sleep(150);
  await mouse("mousePressed", x, y, 1);
  await sleep(60);
  await mouse("mouseReleased", x, y);
  // The app reacts in its next frame, which can take a while to be drawn.
  await sleep(300);
  await idle();
};
const shot = async (step) => {
  const { data } = await send("Page.captureScreenshot", { format: "png" }, page);
  fs.writeFileSync(path.join(out, `${name}-${step}.png`), Buffer.from(data, "base64"));
};
const forget = () => js("bench.frames.length = bench.tasks.length = 0");
// Until nothing has been drawn for a second and a half.
const idle = async () => {
  for (const end = Date.now() + 120000; Date.now() < end; await sleep(200)) {
    if ((await js("performance.now() - (bench.frames.at(-1)?.[0] ?? 0)")) > 1500) return;
  }
};
const quantile = (values, q) => [...values].sort((a, b) => a - b)[Math.floor((values.length - 1) * q)];
const round = (value) => Math.round(value * 10) / 10;
const memory = async (step) => {
  sample();
  report(`memory ${step}`, { page_wasm_mb: mb(await js("bench.memory.buffer.byteLength")), page_process_peak_mb: mb(resident) });
  resident = 0;
};
const longest = async (step) => {
  const times = (await js("bench.frames")).map((f) => f[1]);
  const tasks = await js("bench.tasks");
  report(`page blocked ${step}`, {
    longest_frame_ms: Math.round(Math.max(...times)),
    longest_task_ms: Math.round(Math.max(0, ...tasks)),
    tasks_over_50_ms: tasks.length,
  });
};
// Turns the view by dragging from an empty place for some seconds.
const turn = async (step, x, y, ms = 5000) => {
  await idle();
  await forget();
  await mouse("mouseMoved", x, y);
  await mouse("mousePressed", x, y, 1);
  for (const start = Date.now(); Date.now() - start < ms; await sleep(4)) {
    const t = (Date.now() - start) / 1000;
    await mouse("mouseMoved", Math.round(x + 150 * Math.sin(t * 1.5)), Math.round(y - 40 - 40 * Math.sin(t)), 1);
  }
  const frames = await js("bench.frames");
  await mouse("mouseReleased", x, y);
  const gaps = frames.slice(1).map((f, i) => f[0] - frames[i][0]);
  const app = frames.map((f) => f[1]);
  report(`turn ${step}`, {
    frames_per_s: round((1000 * gaps.length) / (frames.at(-1)[0] - frames[0][0])),
    gap_p95_ms: round(quantile(gaps, 0.95)),
    app_median_ms: round(quantile(app, 0.5)),
    app_p95_ms: round(quantile(app, 0.95)),
    vertices: quantile(frames.map((f) => f[2]), 0.5),
  });
  await idle();
  await shot(step);
};

let failed = false;
try {
  await send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}/` }, page);
  while (!(await js("!!self.bench?.memory && !document.getElementById('loading')"))) await sleep(20);
  report("renderer", await js(`(() => {
    const gl = document.createElement("canvas").getContext("webgl2");
    return gl.getParameter(gl.getExtension("WEBGL_debug_renderer_info").UNMASKED_RENDERER_WEBGL);
  })()`));
  await idle();
  await memory("start");
  await click(282, 18); // Prepare
  await turn("empty plate", 1400, 300, 3000);

  const empty = (await js("bench.frames.at(-1)[2]")) + 30000;
  await forget();
  const dropped = await js("performance.now()");
  const data = { items: [], files: [path.resolve(model)], dragOperationsMask: 1 };
  for (const type of ["dragEnter", "dragOver", "drop"]) {
    await send("Input.dispatchDragEvent", { type, x: 800, y: 500, data }, page);
  }
  let shown;
  while (!(shown = await js(`bench.frames.find((f) => f[2] > ${empty})`))) await sleep(50);
  report("model shown after", { ms: Math.round(shown[0] + shown[1] - dropped) });
  await idle();
  await longest("loading");
  await memory("loaded");
  await turn("model", 1400, 300);

  await forget();
  worker.started = worker.ended = 0;
  const clicked = Date.now();
  await click(1405, 18); // Slice plate, done once the page is idle again
  while (!worker.ended) {
    if (!worker.started && Date.now() - clicked > 15000) throw new Error("slicing did not start");
    await sleep(20);
  }
  report("slice", { s: round((worker.ended - worker.started) / 1000), worker_wasm_mb: mb(worker.peak) });
  await idle();
  await longest("slicing");
  await memory("sliced");

  await click(417, 18); // Preview
  await turn("preview", 700, 300);

  await forget();
  await click(1474, 18); // the arrow of Export G-code
  await click(1480, 78); // Bambu Lab project (.gcode.3mf)
  await sleep(1500);
  await idle();
  const saved = fs.readdirSync(out).find((f) => f === `${name}.gcode.3mf`);
  if (!saved) throw new Error("nothing was exported");
  await longest("exporting");
  await memory("exported");
} catch (error) {
  failed = true;
  console.error(error);
  await shot("failed").catch(() => {});
}
fs.writeFileSync(path.join(out, `${name}.json`), `${JSON.stringify(results, null, 2)}\n`);
clearInterval(sampling);
const gone = new Promise((done) => browser.on("exit", done));
await send("Browser.close").catch(() => {});
await gone;
socket.close();
server.close();
fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
process.exit(failed ? 1 : 0);
