import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { connect as connectH2 } from 'node:http2';
import { Agent, request } from 'node:https';
import { connect } from 'node:net';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';

const dir = process.argv[2];
const cert = dir + '/cert.pem';
const tls = { ca: readFileSync(cert), servername: 'localhost' };
const server = spawn(dir + '/server', [cert, dir + '/key.pem'], {
    stdio: ['ignore', 'pipe', 'inherit'], timeout: 15000, killSignal: 'SIGKILL',
});
const exit = once(server, 'close');
const lines = createInterface({ input: server.stdout });
const agent = new Agent({ keepAlive: true, maxSockets: 1 });
const host = '127.0.0.1';

async function http1(port, method, path, body) {
    const req = request({ ...tls, host, port, agent, method, path, ALPNProtocols: ['http/1.1'] });
    const response = once(req, 'response');
    req.end(body);
    const [res] = await response;
    assert.equal(req.socket.alpnProtocol, 'http/1.1');
    assert.equal(res.httpVersion, '1.1');
    assert.equal(res.statusCode, 201);
    assert.equal(await text(res), `1 ${method} ${path} ${body}`);
    return req.socket;
}

async function checkStream(stream, expected) {
    const [headers] = await once(stream, 'response');
    assert.equal(headers[':status'], 201);
    assert.equal(await text(stream), expected);
}

let slow, session;
try {
    const { value: ready } = await lines[Symbol.asyncIterator]().next();
    if (!ready) assert.fail(`server failed before announcing port: ${await exit}`);
    assert.match(ready, /^port [1-9]\d*$/);
    const port = Number(ready.split(' ')[1]);

    // A TLS record without a complete header must not block either protocol.
    slow = connect(port, host);
    await once(slow, 'connect');
    slow.resume();
    slow.write(Buffer.from([0x16]));
    const first = await http1(port, 'POST', '/one', 'alpha');

    session = connectH2(`https://${host}:${port}`, tls);
    await once(session, 'connect');
    assert.equal(session.alpnProtocol, 'h2');
    const pending = session.request({ ':method': 'POST', ':path': '/pending' });
    const result = checkStream(pending, '2 POST /pending before-after');
    pending.write('before-');
    // Finishing the later stream first forces independent per-stream request state.
    const next = session.request({ ':method': 'PUT', ':path': '/next' });
    // Both the upload and its echo exceed the default 65,535-byte HTTP/2 window.
    const body = Array.from({ length: 8192 }, (_, i) => `beta-${i}\n`).join('');
    const other = checkStream(next, `2 PUT /next ${body}`);
    next.end(body);
    await Promise.all([result, other.then(() => pending.end('after'))]);
    assert.ok(!slow.destroyed);
    slow.destroy();

    const second = await http1(port, 'GET', '/two', '');
    assert.ok(second === first, 'HTTP/1.1 must reuse the TLS connection');
    assert.deepEqual(await exit, [0, null], 'server must drain the last reply and exit cleanly');
    console.log('TLS reactor HTTP/1.1 + HTTP/2 passed');
} finally {
    slow?.destroy();
    session?.destroy();
    agent.destroy();
    server.kill();
    await exit;
}
