import test from "node:test";
import assert from "node:assert/strict";
import { mount } from "@laylark/viewer";
import { embedURL } from "@laylark/viewer/embed";

test("canonical origins and Worker routing", () => {
  const url = embedURL("https://viewer.test/?shell=serve#key", "https://host.test");
  assert.equal(url.href, "https://viewer.test/?embed=1&origin=https%3A%2F%2Fhost.test");
  for (const origin of ["*", "null", "https://host.test/path", "file://"])
    assert.throws(() => embedURL(url, origin));
});

test("parent binds ready to its child, filters replies and releases listener", () => {
  const events = [], origin = "https://viewer.test", token = "a".repeat(48);
  let receive, sent;
  const frame = { contentWindow: { postMessage: (...args) => { sent = args; } }, remove() {} };
  const host = { location: { origin: "https://host.test" },
    addEventListener: (_, fn) => { receive = fn; },
    removeEventListener: (_, fn) => { assert.equal(fn, receive); receive = null; } };
  const ownerDocument = { defaultView: host, createElement: () => frame };
  const c = mount({ ownerDocument, append() {} }, origin, e => events.push(e));
  const ready = { origin, source: frame.contentWindow, data: JSON.stringify({ type: "ready", token }) };
  receive({ ...ready, source: {} });
  receive({ ...ready, origin: "null" });
  assert.throws(() => c.send({ type: "fit" }));
  receive(ready);
  receive({ ...ready, data: JSON.stringify({ type: "status", token: "bad" }) });
  assert.equal(events.length, 1);
  c.send({ type: "fit" });
  assert.deepEqual(sent, [JSON.stringify({ type: "fit", token }), origin]);
  assert.throws(() => c.loadEnvelope("{}"), /does not support workspace envelope 0\.1/);
  receive({
    ...ready,
    data: JSON.stringify({
      type: "ready",
      token,
      data: { envelope: "0.1", blobAttachments: true, maxControlBytes: 4 * 1024 * 1024, maxWorkspaceBytes: 8 * 1024 * 1024, maxFiles: 512 }
    })
  });
  const ab = new Uint8Array([1, 2, 3, 4]).buffer;
  c.loadEnvelope("{\"schema\":\"laylark.workspace_envelope\"}", { b0: ab });
  assert.equal(sent[0].laylark_envelope_v1, true);
  assert.equal(sent[0].type, "load_envelope");
  assert.equal(sent[0].token, token);
  assert.equal(sent[0].attachments.b0, ab);
  assert.equal(sent[1], origin);
  assert.deepEqual(sent[2], [ab]);
  assert.throws(() => c.send({ type: "load", data: { source: "界".repeat(1500000) } }), RangeError);
  c.dispose();
  assert.equal(receive, null);
  assert.throws(() => c.send({ type: "fit" }));
  assert.throws(() => c.loadEnvelope("{}"));
});
