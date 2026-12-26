import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import {
  parsePanelKey, importPanelKey, makePanelHeaders, verifyPanelResponse, snapshotStorageKey,
  mergePushSnapshot, buildPullFiles, applyPullAck, bytesToBase64, warmServiceWorker, createSnapshotStore
} from '../ui/render/panel-protocol.js';

test('panel request and response use distinct HMAC domains', async () => {
  const secret = 'test_key', nonce = 'abcdefgh';
  assert.equal(parsePanelKey('#k=test_key'), secret);
  for (const hash of ['#k=bad', '#k=a!bcdefgh', '#k=test_key&k=duplicate']) assert.equal(parsePanelKey(hash), null);
  const key = await importPanelKey(secret);
  const mac = text => createHmac('sha256', secret).update(text).digest('hex');
  const headers = await makePanelHeaders(key, nonce);
  assert.equal(headers['X-Laylark-Panel-Key'], mac('request:' + nonce));
  const response = { headers: new Headers({ 'X-Laylark-Panel': '1', 'X-Laylark-Panel-Proof': mac(nonce) }) };
  assert.ok(await verifyPanelResponse(response, key, nonce));
  assert.ok(!await verifyPanelResponse(response, key, 'different'));
  const id = await snapshotStorageKey(secret, 'http://localhost:1');
  assert.ok(!id.includes(secret));
  assert.notEqual(id, await snapshotStorageKey(secret, 'http://localhost:2'));
});

test('push decodes binary and preserves pending comments, conflict and keep do not clear them', () => {
  const bytes = new Uint8Array([255, 0, 128]);
  const comments = { pendingCount: 1, files: { note: { text: 'a', rev: 1, pending: true, created: true } } };
  const snap = mergePushSnapshot({ comments, revision: 2 }, { workspace: {
    project: { entryFile: 'a.lyk' }, styles: [], files: { blob: { encoding: 'base64', data: bytesToBase64(bytes) } }
  } });
  assert.deepEqual(snap.files.blob, bytes);
  const sent = buildPullFiles(snap.comments);
  const ack = { ok: true, baseHashes: { note: 'disk' } };
  assert.equal(applyPullAck(comments, sent, { ok: false, conflict: true }), comments);
  const kept = applyPullAck(comments, sent, { ...ack, keep: true });
  assert.equal(kept.pendingCount, 1);
  assert.equal(kept.files.note.baseHash, 'disk');
  assert.equal(applyPullAck(comments, sent, ack).pendingCount, 0);
  comments.files.note.rev++;
  assert.equal(applyPullAck(comments, sent, ack).pendingCount, 1);
});

test('IndexedDB commits a revision once and rejects stale writes', async () => {
  const db = new Map();
  const factory = { open() {
    const request = { result: { transaction() {
      const tx = {
        abort() { tx.onabort(); },
        objectStore: () => ({
          get(id) {
            const req = { result: db.get(id) };
            queueMicrotask(() => { req.onsuccess(); tx.oncomplete(); });
            return req;
          },
          put(data, id) { db.set(id, structuredClone(data)); }
        })
      };
      return tx;
    } } };
    queueMicrotask(() => request.onsuccess());
    return request;
  } };
  const store = await createSnapshotStore('key', factory);
  assert.equal(await store.read(), null);
  assert.equal((await store.write({ revision: 0 })).revision, 1);
  await assert.rejects(store.write({ revision: 0 }), /revision conflict/);
  assert.equal((await store.read()).revision, 1);
});

test('an unresponsive service worker ready promise times out', async () => {
  await assert.rejects(warmServiceWorker({ register() {}, ready: new Promise(() => {}) }, 10), /timed out/);
});
