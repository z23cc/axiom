import fs from 'node:fs';
import { execFileSync } from 'node:child_process';

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

/**
 * Copies `text` into the memory of the client. Returns the `str` for its functions. It stays there
 * until `freeStr`, also if the function that takes it throws.
 */
export function writeStr(exports, text) {
  const bytes = encoder.encode(text);
  const str = exports.axiom_str_alloc(bytes.length);
  new Uint8Array(exports.memory.buffer, exports.axiom_str_ptr(str), bytes.length).set(bytes);
  return str;
}

/** The text of a `str` of the client. */
export function readStr(exports, str) {
  const length = exports.axiom_str_byte_len(str);
  return decoder.decode(new Uint8Array(exports.memory.buffer, exports.axiom_str_ptr(str), length));
}

/** Frees a `str` from `writeStr` or the result of a function of the client. Throws for any other. */
export function freeStr(exports, str) {
  exports.axiom_str_free(str);
}

function writeF64(value) {
  if (!Number.isFinite(value)) return JSON.stringify(String(value));
  return Object.is(value, -0) ? '-0' : String(value);
}

/** `value`, an argument in Wasm, as JSON text. */
function encode(type, value, exports) {
  switch (type) {
    case 'u64': return BigInt.asUintN(64, value).toString();
    case 'i64': return BigInt.asIntN(64, value).toString();
    case 'f64': return writeF64(value);
    case 'bool': return value ? 'true' : 'false';
    case 'str': return JSON.stringify(readStr(exports, value));
  }
  throw new Error(`unknown type ${type}`);
}

/** The value in Wasm of a result. In `result`, a number is `{ number: text }`. */
function decode(type, result, exports) {
  const text = result?.number;
  const integer = /^-?\d+$/.test(text) ? BigInt(text) : null;
  if (type === 'u64' && integer !== null && BigInt.asUintN(64, integer) === integer) return integer;
  if (type === 'i64' && integer !== null && BigInt.asIntN(64, integer) === integer) return integer;
  if (type === 'f64' && text !== undefined) return Number(text);
  if (type === 'f64' && ['NaN', 'Infinity', '-Infinity'].includes(result)) return Number(result);
  if (type === 'bool' && typeof result === 'boolean') return result ? 1 : 0;
  if (type === 'str' && typeof result === 'string') return writeStr(exports, result);
  if (type === 'unit' && result === null) return 0n;
  throw new Error(`the server sent a wrong result, expected ${type}`);
}

/** `JSON.parse` rounds large integers, so this keeps the text of each number. */
function parseReply(reply) {
  const token = /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  return JSON.parse(reply.replace(token, (t) => (t[0] === '"' ? t : `{"number":"${t}"}`)));
}

/** Sends the body of a request to an endpoint and returns the text of the reply. */
export function createHttpTransport(baseUrl) {
  // A call from Wasm has to wait for the reply, and `fetch` cannot do that in the same process.
  const post = `
    const body = require('node:fs').readFileSync(0);
    const headers = { 'content-type': 'application/json' };
    fetch(process.argv[1], { method: 'POST', headers, body })
      .then((r) => r.text())
      .then((t) => process.stdout.write(t));`;
  return (path, body) => {
    const options = { input: body, encoding: 'utf8', maxBuffer: Infinity };
    return execFileSync(process.execPath, ['-e', post, baseUrl + path], options);
  };
}

export async function loadAxiomClient(wasmPath, { baseUrl = 'http://127.0.0.1:8787', transport } = {}) {
  const send = transport || createHttpTransport(baseUrl);
  let exports = null;
  const call = ({ path, params, result }) => (...args) => {
    const sent = args.map((arg, nth) => encode(params[nth], arg, exports));
    const reply = parseReply(send(path, `{"args":[${sent.join(',')}]}`));
    if (reply.ok !== true) throw new Error(reply.error || 'the server sent no result');
    return decode(result, reply.result, exports);
  };
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(wasmPath), {
    env: {
      clock_now: () => BigInt(Math.floor(Date.now() / 1000)),
      console_str: (ptr, len) => console.log(decoder.decode(new Uint8Array(exports.memory.buffer, ptr, len))),
    },
    rpc: Object.fromEntries(Object.entries(ENDPOINTS).map(([name, endpoint]) => [name, call(endpoint)])),
  });
  exports = instance.exports;
  return { exports, exportedNames: EXPORTED_NAMES };
}
