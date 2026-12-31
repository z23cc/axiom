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

const sessions = new Map();
const disconnected = [];
legacy.on('upgrade', (req, socket) => {
    const path = req.url;
    assert.ok(!sessions.has(path), 'unexpected reconnect to ' + path);
    const messages = [];
    sessions.set(path, messages);
    disconnected.push(once(socket, 'close'));
    socket.on('end', () => socket.end());
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] +
        '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n' +
        'Connection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');

    // Start a message, then close or stall without a final continuation.
    if (path === '/peer') socket.write(Buffer.from([0x01, 1, 65, 0x88, 0]));
    if (path === '/stall') socket.write(Buffer.from([0x01, 1, 65]));

    function handleFrame(type, payload) {
        if (type === 0x8a) {
            assert.equal(path, '/session');
            assert.deepEqual(payload, Buffer.from([42, 0, 255]));
            messages.push('PONG');
            // Finish the fragmented message only after the client answers PING.
            socket.write(Buffer.from([0x80, 1, 66]));
            return;
        }
        if (type === 0x88) {
            messages.push('CLOSE');
            if (path === '/session') socket.write(Buffer.from([0x88, 0]));
            return;
        }
        assert.equal(type, 0x81);
        const text = payload.toString();
        messages.push(text);
        if (path === '/echo') {
            socket.write(Buffer.from([0x01, 1, 72, 0x8a, 1, 42, 0x80, 1, 105]));
        } else if (path === '/session') {
            // Each receive fits the 1 s timeout, but both together exceed it.
            const reply = text === 'first'
                ? [0x01, 1, 65, 0x89, 3, 42, 0, 255]
                : [0x82, 2, 0, 255];
            setTimeout(() => socket.write(Buffer.from(reply)), 600);
        }
    }

    // Only short masked client frames are expected. TLS may split or combine them.
    let frames = Buffer.alloc(0);
    socket.on('data', chunk => {
        frames = Buffer.concat([frames, chunk]);
        while (frames.length >= 6) {
            assert.ok(frames[1] & 0x80);
            const length = frames[1] & 0x7f;
            assert.ok(length < 126);
            if (frames.length < 6 + length) return;
            const payload = frames.subarray(6, 6 + length);
            for (let i = 0; i < length; i++) payload[i] ^= frames[2 + i % 4];
            handleFrame(frames[0], payload);
            frames = frames.subarray(6 + length);
        }
    });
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
        ...['/session', '/peer', '/stall', '/silent', '/drop'].map(path => 'wss://' + old + path),
    ], { timeout: 40000 });
    process.stdout.write(stdout);
    assert.match(stdout, /^tls13 0 200 1 84$/m);
    assert.match(stdout, /^h2 0 200 1 72$/m);
    await Promise.all(disconnected);
    assert.deepEqual(sessions.get('/echo'), ['Hi', 'CLOSE']);
    assert.match(stdout, /^echo 0 101 2 72 105$/m);
    assert.match(stdout, /^open 0 200 3$/m);
    assert.match(stdout, /^tls12 [1-9]\d* 0 0 -1$/m);
    assert.match(stdout, /^http1 [1-9]\d* 0 0 -1$/m);
    assert.deepEqual(sessions.get('/session'), ['first', 'PONG', 'second', 'CLOSE']);
    assert.deepEqual(sessions.get('/peer'), ['CLOSE']);
    assert.deepEqual(sessions.get('/stall'), []);
    assert.deepEqual(sessions.get('/silent'), ['CLOSE']);
    assert.deepEqual(sessions.get('/drop'), ['bye', 'CLOSE']);
    assert.match(stdout, /^connect 0$/m);
    assert.match(stdout, /^send1 0$/m);
    assert.match(stdout, /^send2 0$/m);
    assert.match(stdout, /^first 0 101 2 65 66$/m);
    assert.match(stdout, /^second 0 101 2 0 255$/m);
    assert.match(stdout, /^close 0$/m);
    assert.match(stdout, /^close-again 0$/m);
    assert.match(stdout, /^untrusted 60$/m);
    assert.match(stdout, /^peer 52 0 0 -1$/m);
    assert.match(stdout, /^stall 0$/m);
    assert.match(stdout, /^timeout 28 0 0 -1$/m);
    assert.match(stdout, /^poisoned 28 28$/m);
    assert.match(stdout, /^close-timeout 0 28$/m);
    assert.match(stdout, /^drop 0 0$/m);
} finally {
    modern.close();
    legacy.close();
}
