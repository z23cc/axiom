const assert = require("node:assert/strict");
const { ax_add } = require(process.argv[2]);

for (const [a, b, expected] of [[-8n, 50n, 42n], [-(1n << 53n), -1n, -9007199254740993n]]) {
  const result = ax_add(a, b);
  assert.equal(result, expected);
  console.log(`Node: ax_add(${a}, ${b}) = ${result}`);
}
