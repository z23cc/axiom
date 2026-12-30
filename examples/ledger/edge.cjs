const { WASI } = require('node:wasi');
const { readFileSync } = require('node:fs');
const wasi = new WASI({ version: 'preview1', returnOnExit: true, args: [], env: {} });
const moduleBytes = readFileSync(process.argv[2]);
const instance = new WebAssembly.Instance(new WebAssembly.Module(moduleBytes), wasi.getImportObject());
process.exitCode = wasi.start(instance);
