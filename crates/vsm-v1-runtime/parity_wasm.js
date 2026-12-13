// Parity tầng 1 trên đúng đường WASM SIMD (không chỉ native scalar).
const fs = require("fs");
const path = require("path");
const { WasmRuntime } = require("./pkg/vsm_v1_runtime.js");

const bytes = fs.readFileSync(path.join(__dirname, "..", "data", "vsm", "d2.vsm"));
const vectors = JSON.parse(
  fs.readFileSync(path.join(__dirname, "..", "parity_vectors.json"), "utf8")
);
const runtime = new WasmRuntime(bytes);

let maxLogit = 0;
let maxProb = 0;
for (const sentence of vectors.sentences) {
  const t = sentence.tokens.length;
  runtime.forward_only(sentence.tokens.join(" "));
  const logits = runtime.logits();
  for (let i = 0; i < t; i++) {
    const row = logits.slice(i * 3, i * 3 + 3);
    const max = Math.max(...row);
    const denom = row.reduce((sum, value) => sum + Math.exp(value - max), 0);
    for (let c = 0; c < 3; c++) {
      maxLogit = Math.max(
        maxLogit,
        Math.abs(row[c] - sentence.logits[i][c])
      );
    }
    const prob = Math.exp(row[1] - max) / denom;
    maxProb = Math.max(maxProb, Math.abs(prob - sentence.p_typo[i]));
  }
}
console.log(
  `parity wasm ${vectors.sentences.length}/${vectors.sentences.length} câu | ` +
    `max logit Δ=${maxLogit.toExponential(3)} | max p Δ=${maxProb.toExponential(3)}`
);
if (maxLogit >= 1e-3 || maxProb >= 1e-3) {
  process.exit(1);
}
