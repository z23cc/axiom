import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:https';
import { performance } from 'node:perf_hooks';
import { promisify } from 'node:util';

const dir = process.argv[2];
const ca = dir + '/localhost.pem';
const responses = new Map();
let wakeStart;
const server = createServer({
    cert: readFileSync(ca), key: readFileSync(dir + '/localhost.key'), minVersion: 'TLSv1.3',
}, (req, res) => {
    assert.equal(req.method, 'GET');
    assert.ok(!responses.has(req.url), 'unexpected retry of ' + req.url);
    responses.set(req.url, res);
    if (req.url === '/wake') wakeStart = performance.now();
    if (req.url === '/scope' || req.url === '/wake') {
        res.write('unfinished');
        return;
    }
    if (req.url !== '/fast') {
        res.writeHead(200, { 'Content-Length': 2 });
        res.write('X');
    }
    if (responses.size === 3) {
        for (const path of ['/deadline', '/cancel']) {
            assert.equal(responses.get(path).destroyed, false);
        }
        responses.get('/fast').end(Buffer.from([0, 255]));
    }
});

try {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = 'https://localhost:' + server.address().port;
    const start = performance.now();
    const { stdout } = await promisify(execFile)(dir + '/request', [
        ca, base + '/deadline', base + '/cancel', base + '/fast', base + '/scope', base + '/wake', base + '/order',
    ], { timeout: 10000 });
    const wakeElapsed = performance.now() - wakeStart;
    const elapsed = wakeStart - start;
    process.stdout.write(stdout);
    assert.match(stdout, /^fast 0 200 2 0 255$/m);
    assert.match(stdout, /^cancel 42 0 0 -1$/m);
    assert.match(stdout, /^deadline 28 0 0 -1$/m);
    assert.match(stdout, /^scope 42 0 0 -1$/m);
    assert.match(stdout, /^order 42 42 28$/m);
    assert.match(stdout, /^wake 42 0 0 -1$/m);
    assert.ok(wakeElapsed < 1000, 'cancellation did not wake the wait within 1 s: ' + wakeElapsed + ' ms');
    // The 1.5 s request and 100 ms scope must both beat the 5 s wait budgets.
    assert.ok(elapsed >= 1500 && elapsed < 5000, 'unexpected elapsed time: ' + elapsed + ' ms');
} finally {
    server.close();
}
