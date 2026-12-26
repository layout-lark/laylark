'use strict';

// Binary stdio transport. The extension only consumes frames from its own child.
const { spawn } = require('node:child_process');

function connect(executable, args, publish, failed) {
  const child = spawn(executable, args, { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] });
  const pending = new Map();
  let nextId = 0;
  let stopped = false;
  let header = '';
  let body;
  let received = 0;

  function stop(error) {
    if (stopped) return;
    stopped = true;
    for (const entry of pending.values()) entry.reject(error);
    pending.clear();
    child.kill();
    if (error) failed(error);
  }

  function write(message) {
    if (stopped) return;
    const body = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...message }));
    if (body.length > 32 * 1024 * 1024) return stop(new Error('Laylark message exceeds 32 MiB'));
    child.stdin.write('Content-Length: ' + body.length + '\r\n\r\n');
    child.stdin.write(body);
  }

  function notify(method, params) {
    write({ method, params });
  }

  function request(method, params, token) {
    if (stopped || token?.isCancellationRequested) return Promise.resolve(null);
    const id = ++nextId;
    const listener = token?.onCancellationRequested(() => notify('$/cancelRequest', { id }));
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      write({ id, method, params });
    }).finally(() => listener?.dispose());
  }

  function accept(message) {
    if (message.method === 'textDocument/publishDiagnostics') return publish(message.params);
    const item = pending.get(message.id);
    if (!item) return;
    pending.delete(message.id);
    if (message.error && message.error.code !== -32800) {
      item.reject(new Error(message.error.message));
    } else {
      item.resolve(message.result ?? null);
    }
  }

  child.once('error', stop);
  child.stdin.on('error', stop);
  child.stdout.on('error', stop);
  child.once('close', code => stop(new Error('Laylark server exited (' + code + ')')));
  child.stdout.on('data', chunk => {
    try {
      let offset = 0;
      while (offset < chunk.length) {
        if (!body) {
          header += String.fromCharCode(chunk[offset++]);
          if (header.length > 8192) throw new Error('Invalid Laylark header');
          if (!header.endsWith('\r\n\r\n')) continue;
          const match = /^Content-Length: (\d+)\r\n\r\n$/i.exec(header);
          if (!match || !+match[1] || +match[1] > 64 * 1024 * 1024) throw new Error('Invalid Laylark length');
          body = Buffer.alloc(+match[1]);
          header = '';
          received = 0;
          continue;
        }
        const taken = chunk.copy(body, received, offset);
        offset += taken;
        received += taken;
        if (received === body.length) {
          accept(JSON.parse(body.toString('utf8')));
          body = undefined;
        }
      }
    } catch (error) {
      stop(error);
    }
  });

  return {
    notify, request,
    async shutdown() {
      if (stopped) return;
      const timer = setTimeout(() => stop(), 2000);
      try {
        await request('shutdown', null);
        notify('exit');
        child.stdin.end();
        stopped = true;
      } finally {
        clearTimeout(timer);
      }
    },
  };
}

module.exports = { connect };
