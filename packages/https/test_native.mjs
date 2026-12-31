import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createSecureServer } from 'node:http2';
import { createServer } from 'node:https';
import { promisify } from 'node:util';

const dir = process.argv[2];
const ca = dir + '/localhost.pem';
const credentials = { cert: readFileSync(ca), key: readFileSync(dir + '/localhost.key') };
const modern = createSecureServer({ ...credentials, minVersion: 'TLSv1.3', allowHTTP1: true });
modern.on('request', (req, res) => {
    assert.equal(req.socket.getProtocol(), 'TLSv1.3');
    if (req.url === '/tls13') {
        res.end('T');
    } else {
        assert.equal(req.url, '/h2');
        assert.equal(req.httpVersionMajor, 2);
        res.end('H');
    }
});
const legacy = createServer({ ...credentials, maxVersion: 'TLSv1.2' }, (req, res) => res.end('old'));

let echoed = false;
legacy.on('upgrade', (req, socket) => {
    assert.equal(req.url, '/echo');
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] +
        '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n' +
        'Connection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');

    // The client sends one masked, two-byte text frame. Split the reply around a pong.
    let frame = Buffer.alloc(0);
    function receive(chunk) {
        frame = Buffer.concat([frame, chunk]);
        if (frame.length < 8) return;
        socket.off('data', receive);
        assert.equal(frame[0], 0x81);
        assert.equal(frame[1], 0x82);
        const first = frame[6] ^ frame[2], second = frame[7] ^ frame[3];
        assert.equal(String.fromCharCode(first, second), 'Hi');
        echoed = true;
        socket.write(Buffer.from([0x01, 1, first, 0x8a, 1, 42, 0x80, 1, second]));
    }
    socket.on('data', receive);
});

async function listen(server) {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    return 'localhost:' + server.address().port;
}

try {
    const current = await listen(modern);
    const old = await listen(legacy);
    const { stdout } = await promisify(execFile)(dir + '/client', [
        ca, 'https://' + current + '/tls13', 'https://' + current + '/h2',
        'wss://' + old + '/echo', 'https://' + old + '/',
    ], { timeout: 40000 });
    process.stdout.write(stdout);
    assert.match(stdout, /^tls13 0 200 1 84$/m);
    assert.match(stdout, /^h2 0 200 1 72$/m);
    assert.ok(echoed);
    assert.match(stdout, /^echo 0 101 2 72 105$/m);
    assert.match(stdout, /^open 0 200 3$/m);
    assert.match(stdout, /^tls12 [1-9]\d* 0 0 -1$/m);
    assert.match(stdout, /^http1 [1-9]\d* 0 0 -1$/m);
} finally {
    modern.close();
    legacy.close();
}
