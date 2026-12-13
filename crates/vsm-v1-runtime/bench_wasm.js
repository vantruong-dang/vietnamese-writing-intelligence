// Đo latency thật trên V8 WASM (SIMD128) với d2.vsm.
// Chạy sau: wasm-pack build --target nodejs --release --out-dir pkg
const fs = require("fs");
const path = require("path");
const { WasmRuntime } = require("./pkg/vsm_v1_runtime.js");

const bytes = fs.readFileSync(path.join(__dirname, "..", "data", "vsm", "d2.vsm"));
const runtime = new WasmRuntime(bytes);

const words = [
  "kiểm", "tra", "chính", "tả", "tiếng", "Việt", "và", "mã", "nguồn", "dduowjc",
];
const sentence = (n) =>
  Array.from({ length: n }, (_, i) => words[i % words.length]).join(" ");

for (const n of [16, 64]) {
  const text = sentence(n);
  for (let i = 0; i < 10; i++) runtime.forward_only(text);
  const runs = 200;
  const t0 = process.hrtime.bigint();
  for (let i = 0; i < runs; i++) runtime.forward_only(text);
  const ms = Number(process.hrtime.bigint() - t0) / 1e6 / runs;
  console.log(
    `${n} token: ${ms.toFixed(3)} ms/câu | ${(n / (ms / 1000)).toFixed(1)} token/s (V8 WASM SIMD)`
  );
}
