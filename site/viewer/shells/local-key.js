// The key of the session with the local program (viewer/local/serve.py), for the page it
// serves (`?shell=local`). The program gives it once, in the fragment of the address it goes
// on to after its one-time address (`/?shell=local#k=KEY`): a fragment is not sent to any
// server. It is kept in this tab's sessionStorage, so that a reload has it, and not in a
// cookie, which a browser would send to every port of the same address. Every request of
// the page to its own origin carries it in the header X-Laylark-Key.

const NAME = 'laylark-local-key';

let key = '';
try { key = sessionStorage.getItem(NAME) || ''; } catch { /* no storage: held while open */ }
const given = new URLSearchParams(location.hash.slice(1)).get('k');
if (given) {
  key = given;
  try { sessionStorage.setItem(NAME, key); } catch { /* as above */ }
  history.replaceState(null, '', location.pathname + location.search);
}

export function hasKey() { return !!key; }

// fetch() to the program, with the key; never used for another origin.
export function request(path, init = {}) {
  const url = new URL(path, location.href);
  if (url.origin !== location.origin) throw new Error('只向本机程序发请求');
  const headers = new Headers(init.headers);
  headers.set('X-Laylark-Key', key);
  return fetch(url, Object.assign({}, init, {headers, cache: 'no-store'}));
}
