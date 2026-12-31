const assert = require("node:assert/strict");
const { ax_add, ax_frame } = require(process.argv[2]);

for (const [a, b, expected] of [[-8n, 50n, 42n], [-(1n << 53n), -1n, -9007199254740993n]]) {
  const result = ax_add(a, b);
  assert.equal(result, expected);
  console.log(`Node: ax_add(${a}, ${b}) = ${result}`);
}

assert.deepEqual(ax_frame(Buffer.from([2, 0, 255])), { ok: 2n });
assert.deepEqual(ax_frame(Buffer.from([2, 0])), { err: 2n });
assert.deepEqual(ax_frame(Buffer.alloc(0)), { err: 0n });
