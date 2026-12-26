// Zero-dependency consumer for laylark.workspace_envelope 0.1 (Browser, WebWorker, Node 22).
// Outer JSON is parsed with a strict recursive-descent parser that rejects duplicate keys,
// unknown keys, lone Unicode surrogates, and non-integer size tokens.
// Inner eval_config is scanned read-only for directory references and forwarded verbatim
// without JS JSON.parse/JSON.stringify round-tripping so >2^53 integers and E4-10 checks stay intact.

export const ENVELOPE_SCHEMA = 'laylark.workspace_envelope';
export const ENVELOPE_VERSION = '0.1';
export const MAX_CONFIG_BYTES = 65536;
export const MAX_CONTROL_BYTES = 65536;
export const MAX_WORKSPACE_FILES = 512;
export const MAX_WORKSPACE_BYTES = 8 * 1024 * 1024;
export const MAX_SEARCH_LIST = 64;
export const MAX_VPATH_BYTES = 1024;
export const MAX_VPATH_SEGMENTS = 64;
export const MAX_EMBED_CONTROL_BYTES = 4 * 1024 * 1024;
export const MAX_ENVELOPE_TEXT_BYTES = MAX_EMBED_CONTROL_BYTES;
export const MAX_WEB_MANIFEST_BYTES = 16 * 1024 * 1024;
const MAX_U64_REVISION = '18446744073709551615';

const utf8 = new TextEncoder();
const utf8Fatal = new TextDecoder('utf-8', { fatal: true });
const NUM_TOKEN = Symbol('jsonNumber');
const DIR_KEY_RE = /^[A-Za-z0-9_-]{1,128}$/;
const SHA256_RE = /^[0-9a-f]{64}$/;
const BLOB_ID_RE = /^[A-Za-z0-9._-]{1,128}$/;
const SAFE_UINT_RE = /^(?:0|[1-9]\d*)$/;
const PUBLIC_HOST_RE = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+$/;

export class EnvelopeError extends Error {
  constructor(message, code = 'ENVELOPE_INVALID') {
    super(message);
    this.name = 'EnvelopeError';
    this.code = code;
  }
}

function fail(message, code = 'ENVELOPE_INVALID') {
  throw new EnvelopeError(message, code);
}

function isPlainObject(v) {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

export function isArrayBuffer(v) {
  return v instanceof ArrayBuffer || Object.prototype.toString.call(v) === '[object ArrayBuffer]';
}

function hasLoneSurrogate(str) {
  for (let i = 0; i < str.length; i++) {
    const c = str.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff) {
      if (i + 1 >= str.length) return true;
      const lo = str.charCodeAt(i + 1);
      if (lo < 0xdc00 || lo > 0xdfff) return true;
      i++;
    } else if (c >= 0xdc00 && c <= 0xdfff) {
      return true;
    }
  }
  return false;
}

// Strict RFC 8259 recursive-descent JSON parser.
// - Rejects duplicate keys at any object level when rejectDuplicates === true.
// - Rejects lone UTF-16 surrogates both in source and in \uXXXX escapes.
// - Preserves raw JSON number tokens as { [NUM_TOKEN]: raw } so integers are never rounded through Number().
function parseStrictJson(text, { rejectDuplicates = true, maxDepth = 64, collectPairs = false } = {}) {
  if (typeof text !== 'string') fail('Expected UTF-8 JSON string');
  if (hasLoneSurrogate(text)) fail('Invalid Unicode: lone surrogate in JSON');
  const len = text.length;
  let pos = 0;

  function skipWs() {
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) pos++;
      else break;
    }
  }

  function hex4() {
    if (pos + 4 > len) fail('Truncated Unicode escape');
    let val = 0;
    for (let i = 0; i < 4; i++) {
      const c = text.charCodeAt(pos++);
      let d;
      if (c >= 0x30 && c <= 0x39) d = c - 0x30;
      else if (c >= 0x41 && c <= 0x46) d = c - 0x41 + 10;
      else if (c >= 0x61 && c <= 0x66) d = c - 0x61 + 10;
      else fail('Invalid hex digit in Unicode escape');
      val = (val << 4) | d;
    }
    return val;
  }

  function parseString() {
    if (text.charCodeAt(pos) !== 0x22) fail('Expected JSON string');
    pos++;
    let out = '';
    let start = pos;
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x22) {
        out += text.slice(start, pos);
        pos++;
        return out;
      }
      if (c < 0x20) fail('Unescaped control character in JSON string');
      if (c === 0x5c) {
        out += text.slice(start, pos);
        pos++;
        if (pos >= len) fail('Unterminated escape sequence');
        const esc = text.charCodeAt(pos++);
        switch (esc) {
          case 0x22:
            out += '"';
            break;
          case 0x5c:
            out += '\\';
            break;
          case 0x2f:
            out += '/';
            break;
          case 0x62:
            out += '\b';
            break;
          case 0x66:
            out += '\f';
            break;
          case 0x6e:
            out += '\n';
            break;
          case 0x72:
            out += '\r';
            break;
          case 0x74:
            out += '\t';
            break;
          case 0x75: {
            const hi = hex4();
            if (hi >= 0xd800 && hi <= 0xdbff) {
              if (pos + 2 > len || text.charCodeAt(pos) !== 0x5c || text.charCodeAt(pos + 1) !== 0x75) {
                fail('Invalid Unicode: lone high surrogate escape');
              }
              pos += 2;
              const lo = hex4();
              if (lo < 0xdc00 || lo > 0xdfff) fail('Invalid Unicode: invalid low surrogate escape');
              out += String.fromCharCode(hi, lo);
            } else if (hi >= 0xdc00 && hi <= 0xdfff) {
              fail('Invalid Unicode: lone low surrogate escape');
            } else {
              out += String.fromCharCode(hi);
            }
            break;
          }
          default:
            fail('Invalid JSON escape sequence');
        }
        start = pos;
      } else {
        pos++;
      }
    }
    fail('Unterminated JSON string');
  }

  function parseNumber() {
    const start = pos;
    if (text.charCodeAt(pos) === 0x2d) pos++;
    if (pos >= len) fail('Invalid JSON number');
    const first = text.charCodeAt(pos);
    if (first === 0x30) {
      pos++;
      if (pos < len) {
        const next = text.charCodeAt(pos);
        if (next >= 0x30 && next <= 0x39) fail('Leading zero in JSON number');
      }
    } else if (first >= 0x31 && first <= 0x39) {
      pos++;
      while (pos < len) {
        const d = text.charCodeAt(pos);
        if (d >= 0x30 && d <= 0x39) pos++;
        else break;
      }
    } else {
      fail('Invalid JSON number');
    }
    if (pos < len && text.charCodeAt(pos) === 0x2e) {
      pos++;
      const fracStart = pos;
      while (pos < len) {
        const d = text.charCodeAt(pos);
        if (d >= 0x30 && d <= 0x39) pos++;
        else break;
      }
      if (pos === fracStart) fail('Invalid fraction in JSON number');
    }
    if (pos < len) {
      const e = text.charCodeAt(pos);
      if (e === 0x65 || e === 0x45) {
        pos++;
        if (pos < len && (text.charCodeAt(pos) === 0x2b || text.charCodeAt(pos) === 0x2d)) pos++;
        const expStart = pos;
        while (pos < len) {
          const d = text.charCodeAt(pos);
          if (d >= 0x30 && d <= 0x39) pos++;
          else break;
        }
        if (pos === expStart) fail('Invalid exponent in JSON number');
      }
    }
    return { [NUM_TOKEN]: text.slice(start, pos) };
  }

  function parseValue(depth) {
    if (depth > maxDepth) fail('JSON nesting depth limit exceeded');
    skipWs();
    if (pos >= len) fail('Unexpected end of JSON');
    const c = text.charCodeAt(pos);
    if (c === 0x7b) return parseObject(depth + 1);
    if (c === 0x5b) return parseArray(depth + 1);
    if (c === 0x22) return parseString();
    if (c === 0x2d || (c >= 0x30 && c <= 0x39)) return parseNumber();
    if (c === 0x74 && text.startsWith('true', pos)) {
      pos += 4;
      return true;
    }
    if (c === 0x66 && text.startsWith('false', pos)) {
      pos += 5;
      return false;
    }
    if (c === 0x6e && text.startsWith('null', pos)) {
      pos += 4;
      return null;
    }
    fail('Unexpected JSON token');
  }

  function parseArray(depth) {
    pos++; // '['
    const arr = [];
    skipWs();
    if (pos < len && text.charCodeAt(pos) === 0x5d) {
      pos++;
      return arr;
    }
    for (;;) {
      arr.push(parseValue(depth));
      skipWs();
      if (pos >= len) fail('Unterminated JSON array');
      const c = text.charCodeAt(pos);
      if (c === 0x5d) {
        pos++;
        return arr;
      }
      if (c !== 0x2c) fail('Expected "," or "]" in JSON array');
      pos++;
    }
  }

  function parseObject(depth) {
    pos++; // '{'
    const obj = Object.create(null);
    const pairs = collectPairs ? [] : null;
    const seen = new Set();
    skipWs();
    if (pos < len && text.charCodeAt(pos) === 0x7d) {
      pos++;
      return collectPairs ? { obj, pairs } : obj;
    }
    for (;;) {
      skipWs();
      if (pos >= len || text.charCodeAt(pos) !== 0x22) fail('Expected JSON object key string');
      const key = parseString();
      if (seen.has(key)) {
        if (rejectDuplicates) fail(`Duplicate JSON key "${key}"`);
      }
      seen.add(key);
      skipWs();
      if (pos >= len || text.charCodeAt(pos) !== 0x3a) fail('Expected ":" after JSON key');
      pos++;
      const value = parseValue(depth);
      obj[key] = value;
      if (pairs) pairs.push([key, value]);
      skipWs();
      if (pos >= len) fail('Unterminated JSON object');
      const c = text.charCodeAt(pos);
      if (c === 0x7d) {
        pos++;
        return collectPairs ? { obj, pairs } : obj;
      }
      if (c !== 0x2c) fail('Expected "," or "}" in JSON object');
      pos++;
    }
  }

  const root = parseValue(0);
  skipWs();
  if (pos !== len) fail('Trailing characters after JSON document');
  return root;
}

function isStrictObject(v) {
  return v !== null && typeof v === 'object' && !Array.isArray(v) && !Object.hasOwn(v, NUM_TOKEN);
}

function expectSafeUint(v, label) {
  if (!v || typeof v !== 'object' || !Object.hasOwn(v, NUM_TOKEN)) {
    fail(`${label} must be a non-negative integer`);
  }
  const raw = v[NUM_TOKEN];
  if (!SAFE_UINT_RE.test(raw)) {
    fail(`${label} must be a canonical non-negative integer without sign, fraction, or exponent`);
  }
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0 || String(n) !== raw) {
    fail(`${label} must be a safe non-negative integer`);
  }
  return n;
}

function expectSha256(v, label) {
  if (typeof v !== 'string' || !SHA256_RE.test(v)) {
    fail(`${label} must be 64 lowercase hex characters`);
  }
  return v;
}

function isPrivateOrIpHost(rawHost, parsedHost) {
  const host = parsedHost.toLowerCase();
  if (!host || host.includes(':') || rawHost.includes('[') || rawHost.includes(']')) return true;
  if (host === 'localhost' || host.endsWith('.localhost')) return true;
  if (
    host.endsWith('.local') ||
    host.endsWith('.internal') ||
    host.endsWith('.localdomain') ||
    host.endsWith('.home.arpa') ||
    host.endsWith('.arpa')
  ) {
    return true;
  }
  // Reject any IPv4 literal (decimal, octal, hex, or numeric TLD).
  const labels = host.split('.');
  if (labels.length < 2) return true;
  if (/^\d+$/.test(labels[labels.length - 1])) return true;
  if (labels.every((l) => /^(?:0x[0-9a-f]+|\d+)$/i.test(l))) return true;
  return false;
}

const HTTPS_PREFIX = 'https:' + '//';

export function validatePublicHttpsUrl(rawUrl, allowedOrigins = null) {
  if (typeof rawUrl !== 'string' || !rawUrl || rawUrl.length > 2048) {
    fail('Expected a non-empty public HTTPS URL');
  }
  if (/[\x00-\x20\x7f]/.test(rawUrl)) fail('URL must not contain whitespace or control characters');
  if (!rawUrl.startsWith(HTTPS_PREFIX)) fail('URL must use HTTPS scheme');
  if (rawUrl.includes('?') || rawUrl.includes('#')) fail('URL must not include query or fragment');

  const afterScheme = rawUrl.slice(HTTPS_PREFIX.length);
  const slashIdx = afterScheme.indexOf('/');
  const authority = slashIdx < 0 ? afterScheme : afterScheme.slice(0, slashIdx);
  if (!authority || authority.includes('@')) fail('URL must not include credentials');

  let url;
  try {
    url = new URL(rawUrl);
  } catch {
    fail('Invalid HTTPS URL');
  }
  if (url.protocol !== 'https:' || url.username || url.password || url.search || url.hash) {
    fail('URL must be a direct public HTTPS URL without credentials, query, or fragment');
  }

  // Extract raw host (before optional :port) and enforce lowercase ASCII canonical DNS name.
  const colonIdx = authority.indexOf(':');
  const rawHost = colonIdx < 0 ? authority : authority.slice(0, colonIdx);
  if (rawHost !== url.hostname || !PUBLIC_HOST_RE.test(rawHost) || isPrivateOrIpHost(rawHost, url.hostname)) {
    fail(`URL host "${rawHost}" must be a public lowercase ASCII domain name`);
  }

  if (allowedOrigins != null) {
    const allowed = new Set();
    for (const o of allowedOrigins) {
      if (typeof o === 'string' && o) allowed.add(o);
    }
    if (!allowed.has(url.origin)) {
      fail(`Origin "${url.origin}" is not in allowed origins`, 'ENVELOPE_MODE');
    }
  }
  return url;
}

function validateDirKey(key, lowerDirKeys) {
  if (!DIR_KEY_RE.test(key)) {
    fail(`Invalid directory key "${key}": must be a single-segment ASCII identifier [A-Za-z0-9_-]+`);
  }
  const lower = key.toLowerCase();
  if (lowerDirKeys.has(lower)) {
    fail(`Case-insensitive directory key conflict for "${key}"`);
  }
  lowerDirKeys.add(lower);
}

function validateRelPath(dirKey, relPath, seenFilesLower, seenDirsLower) {
  if (typeof relPath !== 'string' || !relPath) fail(`Empty relative path in directory "${dirKey}"`);
  if (/[\x00-\x1f\x7f\\:]/.test(relPath) || /^[A-Za-z]:/.test(relPath)) {
    fail(`Illegal characters in relative path "${relPath}"`);
  }
  if (relPath.startsWith('/') || relPath.endsWith('/')) {
    fail(`Relative path "${relPath}" must not start or end with "/"`);
  }
  const segs = relPath.split('/');
  if (segs.length + 1 > MAX_VPATH_SEGMENTS) {
    fail(`Virtual path "${dirKey}/${relPath}" exceeds ${MAX_VPATH_SEGMENTS} segments`, 'ENVELOPE_QUOTA');
  }
  for (const seg of segs) {
    if (!seg) fail(`Empty path segment in "${relPath}"`);
    if (seg === '.' || seg === '..') fail(`Dot segment forbidden in "${relPath}"`);
    if (seg.toLowerCase() === '.git') fail(`".git" segment forbidden in "${relPath}"`);
  }
  const vpath = dirKey + '/' + relPath;
  if (utf8.encode(vpath).byteLength > MAX_VPATH_BYTES) {
    fail(`Virtual path "${vpath}" exceeds ${MAX_VPATH_BYTES} UTF-8 bytes`, 'ENVELOPE_QUOTA');
  }
  const lower = relPath.toLowerCase();
  if (seenFilesLower.has(lower)) {
    fail(`Case-insensitive file collision for "${relPath}" in directory "${dirKey}"`);
  }
  if (seenDirsLower.has(lower)) {
    fail(`File/directory prefix conflict for "${relPath}" in directory "${dirKey}"`);
  }
  let rawPrefix = '';
  let lowerPrefix = '';
  for (let i = 0; i < segs.length - 1; i++) {
    rawPrefix = i === 0 ? segs[0] : rawPrefix + '/' + segs[i];
    lowerPrefix = i === 0 ? segs[0].toLowerCase() : lowerPrefix + '/' + segs[i].toLowerCase();
    if (seenFilesLower.has(lowerPrefix)) {
      fail(`File/directory prefix conflict for "${relPath}" in directory "${dirKey}"`);
    }
    const prevRaw = seenDirsLower.get(lowerPrefix);
    if (prevRaw !== undefined && prevRaw !== rawPrefix) {
      fail(`Case-insensitive directory conflict for "${relPath}" in directory "${dirKey}"`);
    }
    seenDirsLower.set(lowerPrefix, rawPrefix);
  }
  seenFilesLower.add(lower);
  return vpath;
}

// Read-only scan of inner eval_config JSON text.
// Preserves original string untouched; never serializes or coerces >2^53 integers.
function extractEvalConfigInfo(evalConfigText) {
  let root;
  try {
    root = parseStrictJson(evalConfigText, { rejectDuplicates: false, collectPairs: true });
  } catch (e) {
    fail(`eval_config is not valid JSON: ${e.message}`);
  }
  if (!root || !Array.isArray(root.pairs)) fail('eval_config must be a JSON object');

  const referencedDirs = new Set();
  let sawRoots = false;
  let rootCount = 0;
  let entryRoot = null;
  let entryFile = null;
  let entryName = null;
  let singleCell = null;

  for (const [key, val] of root.pairs) {
    if (key === 'entry_root' && typeof val === 'string') entryRoot = val;
    else if (key === 'entry_file' && typeof val === 'string') entryFile = val;
    else if (key === 'entry_name' && typeof val === 'string') entryName = val;
    else if (key === 'single_cell' && val && Array.isArray(val.pairs)) {
      const sc = val.obj;
      singleCell = {
        root: typeof sc.root === 'string' ? sc.root : null,
        file: typeof sc.file === 'string' ? sc.file : null,
        cell: typeof sc.cell === 'string' ? sc.cell : null
      };
    } else if (key === 'roots') {
      if (!val || !Array.isArray(val.pairs)) fail('eval_config.roots must be a JSON object');
      sawRoots = true;
      for (const [rootId, rootVal] of val.pairs) {
        if (!rootVal || !Array.isArray(rootVal.pairs)) {
          fail(`eval_config.roots.${rootId} must be a JSON object`);
        }
        rootCount++;
        let sawPath = false;
        for (const [rk, rv] of rootVal.pairs) {
          if (rk === 'path') {
            if (typeof rv !== 'string' || !rv) {
              fail(`eval_config.roots.${rootId}.path must be a non-empty string`);
            }
            referencedDirs.add(rv);
            sawPath = true;
          }
        }
        if (!sawPath) fail(`eval_config.roots.${rootId}.path is required`);
      }
    } else if (key === 'gds_search_paths') {
      if (val === null) continue;
      if (!Array.isArray(val)) fail('eval_config.gds_search_paths must be an array or null');
      if (val.length > MAX_SEARCH_LIST) {
        fail(`eval_config.gds_search_paths exceeds ${MAX_SEARCH_LIST} entries`, 'ENVELOPE_QUOTA');
      }
      for (const item of val) {
        if (typeof item !== 'string' || !item) {
          fail('eval_config.gds_search_paths entries must be non-empty strings');
        }
        referencedDirs.add(item);
      }
    } else if (key === 'netlist_map') {
      if (val === null) continue;
      if (!val || !Array.isArray(val.pairs)) fail('eval_config.netlist_map must be an object or null');
      for (const [netName, netVal] of val.pairs) {
        if (!netVal || !Array.isArray(netVal.pairs)) {
          fail(`eval_config.netlist_map.${netName} must be a JSON object`);
        }
        for (const [nk, nv] of netVal.pairs) {
          if (nk !== 'roots') continue;
          if (nv === null) continue;
          if (!Array.isArray(nv)) fail(`eval_config.netlist_map.${netName}.roots must be an array or null`);
          if (nv.length === 0) fail(`eval_config.netlist_map.${netName}.roots must not be empty`);
          if (nv.length > MAX_SEARCH_LIST) {
            fail(`eval_config.netlist_map.${netName}.roots exceeds ${MAX_SEARCH_LIST} entries`, 'ENVELOPE_QUOTA');
          }
          for (const dirRef of nv) {
            if (typeof dirRef !== 'string' || !dirRef) {
              fail(`eval_config.netlist_map.${netName}.roots entries must be non-empty strings`);
            }
            referencedDirs.add(dirRef);
          }
        }
      }
    }
  }

  if (!sawRoots || rootCount === 0) fail('eval_config must declare at least one root');
  const entrySummary = singleCell
    ? { mode: 'single_cell', ...singleCell }
    : { mode: 'entry', root: entryRoot, file: entryFile, entryName };
  return { referencedDirs, entrySummary };
}

export function isEnvelopeText(text) {
  if (typeof text !== 'string') return false;
  const trimmed = text.trimStart();
  if (!trimmed.startsWith('{')) return false;
  try {
    const parsed = parseStrictJson(text, { rejectDuplicates: false, collectPairs: true, maxDepth: 64 });
    if (parsed && Array.isArray(parsed.pairs)) {
      return parsed.pairs.some(([k, v]) => k === 'schema' && v === ENVELOPE_SCHEMA);
    }
  } catch {
    // Still route malformed envelope JSON to parseEnvelope so errors are explicit.
    if (/"schema"\s*:\s*"laylark\.workspace_envelope"/.test(trimmed)) return true;
  }
  return false;
}

export function parseEnvelope(text) {
  if (typeof text !== 'string') fail('Envelope must be a UTF-8 JSON string');
  const raw = parseStrictJson(text, { rejectDuplicates: true });
  if (!isStrictObject(raw)) fail('Envelope root must be a JSON object');

  const topKeys = Object.keys(raw);
  const expectedTop = ['schema', 'schema_version', 'eval_config', 'directories'];
  if (topKeys.length !== expectedTop.length || !expectedTop.every((k) => Object.hasOwn(raw, k))) {
    fail('Envelope must contain exactly schema, schema_version, eval_config, and directories');
  }
  if (raw.schema !== ENVELOPE_SCHEMA) {
    fail(`Unsupported envelope schema "${String(raw.schema)}"`);
  }
  if (raw.schema_version !== ENVELOPE_VERSION) {
    fail(`Unsupported envelope schema_version "${String(raw.schema_version)}"`);
  }
  if (typeof raw.eval_config !== 'string' || !raw.eval_config) {
    fail('Envelope eval_config must be a non-empty JSON string');
  }
  const evalConfigBytes = utf8.encode(raw.eval_config).byteLength;
  if (evalConfigBytes > MAX_CONFIG_BYTES) {
    fail(`eval_config exceeds ${MAX_CONFIG_BYTES} bytes (${evalConfigBytes} B)`, 'ENVELOPE_QUOTA');
  }

  const { referencedDirs, entrySummary } = extractEvalConfigInfo(raw.eval_config);

  if (!isStrictObject(raw.directories)) fail('Envelope directories must be a JSON object');
  const dirKeys = Object.keys(raw.directories);
  if (dirKeys.length === 0) fail('Envelope directories must not be empty');

  const lowerDirKeys = new Set();
  for (const key of dirKeys) validateDirKey(key, lowerDirKeys);

  for (const ref of referencedDirs) {
    if (!Object.hasOwn(raw.directories, ref)) {
      fail(`Dangling directory reference "${ref}" in eval_config`);
    }
  }
  for (const key of dirKeys) {
    if (!referencedDirs.has(key)) {
      fail(`Unreferenced directory "${key}" in envelope directories`);
    }
  }

  const directories = [];
  const allEntries = [];
  const seenBlobs = new Set();

  for (const dirKey of dirKeys) {
    const dirObj = raw.directories[dirKey];
    if (!isStrictObject(dirObj)) fail(`Directory "${dirKey}" must be a JSON object`);
    const keys = Object.keys(dirObj);
    const seenFilesLower = new Set();
    const seenDirsLower = new Map();

    if (keys.length === 1 && Object.hasOwn(dirObj, 'files')) {
      const filesObj = dirObj.files;
      if (!isStrictObject(filesObj)) fail(`Directory "${dirKey}".files must be a JSON object`);
      const relPaths = Object.keys(filesObj);
      if (relPaths.length === 0) fail(`Directory "${dirKey}" must not be empty`);
      const items = [];
      for (const relPath of relPaths) {
        const vpath = validateRelPath(dirKey, relPath, seenFilesLower, seenDirsLower);
        const item = filesObj[relPath];
        if (!isStrictObject(item)) fail(`File entry "${vpath}" must be a JSON object`);
        const itemKeys = Object.keys(item);
        const sources = ['src', 'text', 'blob'].filter((k) => Object.hasOwn(item, k));
        if (
          itemKeys.length !== 3 ||
          !Object.hasOwn(item, 'sha256') ||
          !Object.hasOwn(item, 'size') ||
          sources.length !== 1
        ) {
          fail(`File entry "${vpath}" must contain sha256, size, and exactly one of src, text, or blob`);
        }
        const sha256 = expectSha256(item.sha256, `${vpath}.sha256`);
        const size = expectSafeUint(item.size, `${vpath}.size`);
        const sourceKind = sources[0];
        let parsedItem;
        if (sourceKind === 'src') {
          const url = validatePublicHttpsUrl(item.src);
          parsedItem = { dir: dirKey, relPath, vpath, kind: 'src', src: item.src, origin: url.origin, size, sha256 };
        } else if (sourceKind === 'text') {
          if (typeof item.text !== 'string') fail(`File entry "${vpath}".text must be a string`);
          const actualSize = utf8.encode(item.text).byteLength;
          if (actualSize !== size) {
            fail(`Inline text size mismatch for "${vpath}": declared ${size}, got ${actualSize}`, 'ENVELOPE_INTEGRITY');
          }
          parsedItem = { dir: dirKey, relPath, vpath, kind: 'text', text: item.text, size, sha256 };
        } else {
          if (typeof item.blob !== 'string' || !BLOB_ID_RE.test(item.blob)) {
            fail(`Invalid blob attachment ID in "${vpath}"`);
          }
          if (seenBlobs.has(item.blob)) {
            fail(`Duplicate blob attachment ID "${item.blob}"`);
          }
          seenBlobs.add(item.blob);
          parsedItem = { dir: dirKey, relPath, vpath, kind: 'blob', blob: item.blob, size, sha256 };
        }
        items.push(parsedItem);
        allEntries.push(parsedItem);
      }
      directories.push({ id: dirKey, kind: 'files', path: null, items });
    } else if (keys.length === 2 && Object.hasOwn(dirObj, 'path') && Object.hasOwn(dirObj, 'allow')) {
      if (typeof dirObj.path !== 'string' || !dirObj.path || dirObj.path.includes('\0')) {
        fail(`Directory "${dirKey}".path must be a non-empty path string`);
      }
      const allowObj = dirObj.allow;
      if (!isStrictObject(allowObj)) fail(`Directory "${dirKey}".allow must be a JSON object`);
      const relPaths = Object.keys(allowObj);
      if (relPaths.length === 0) fail(`Directory "${dirKey}".allow must not be empty`);
      const items = [];
      for (const relPath of relPaths) {
        const vpath = validateRelPath(dirKey, relPath, seenFilesLower, seenDirsLower);
        const digest = allowObj[relPath];
        if (!isStrictObject(digest)) fail(`Allow entry "${vpath}" must be a JSON object`);
        const dKeys = Object.keys(digest);
        if (dKeys.length !== 2 || !Object.hasOwn(digest, 'sha256') || !Object.hasOwn(digest, 'size')) {
          fail(`Allow entry "${vpath}" must contain exactly sha256 and size`);
        }
        const sha256 = expectSha256(digest.sha256, `${vpath}.sha256`);
        const size = expectSafeUint(digest.size, `${vpath}.size`);
        const parsedItem = { dir: dirKey, relPath, vpath, kind: 'local', size, sha256 };
        items.push(parsedItem);
        allEntries.push(parsedItem);
      }
      directories.push({ id: dirKey, kind: 'local', path: dirObj.path, items });
    } else {
      fail(`Directory "${dirKey}" must contain either { files } or { path, allow }`);
    }
  }

  return Object.freeze({
    schema: ENVELOPE_SCHEMA,
    schemaVersion: ENVELOPE_VERSION,
    evalConfig: raw.eval_config,
    evalConfigBytes,
    entrySummary,
    directories,
    entries: allEntries
  });
}

export function computeControlFrameBytes(evalConfigBytes, entries, revision = MAX_U64_REVISION) {
  const revStr = typeof revision === 'string' && revision ? revision : MAX_U64_REVISION;
  const files = [
    { path: 'eval-config.json', length: evalConfigBytes },
    ...entries.map((e) => ({ path: e.vpath, length: e.size }))
  ];
  // Match packages/runtime/abi.js + packages/runtime/index.js exact wire control frame.
  // Default to 20-char u64::MAX revision width so subsequent revisions can never overflow 64 KiB.
  const control = {
    eval_config: 'eval-config.json',
    cache: false,
    files,
    op: 'record',
    revision: revStr
  };
  return utf8.encode(JSON.stringify(control)).byteLength;
}

export function inspectEnvelope(parsedOrText, options = {}) {
  const parsed = typeof parsedOrText === 'string' ? parseEnvelope(parsedOrText) : parsedOrText;
  if (!parsed || parsed.schema !== ENVELOPE_SCHEMA) fail('Expected parsed envelope');

  const remoteOriginSet = new Set();
  const remoteFiles = [];
  const inlineFiles = [];
  const blobFiles = [];
  const localDirs = [];
  let totalBytes = parsed.evalConfigBytes;

  for (const dir of parsed.directories) {
    if (dir.kind === 'local') {
      localDirs.push({
        id: dir.id,
        path: dir.path,
        files: dir.items.map((it) => {
          totalBytes += it.size;
          return { vpath: it.vpath, relPath: it.relPath, size: it.size, sha256: it.sha256 };
        })
      });
    } else {
      for (const it of dir.items) {
        totalBytes += it.size;
        if (it.kind === 'src') {
          remoteOriginSet.add(it.origin);
          remoteFiles.push({
            vpath: it.vpath,
            dir: it.dir,
            relPath: it.relPath,
            src: it.src,
            origin: it.origin,
            size: it.size,
            sha256: it.sha256
          });
        } else if (it.kind === 'text') {
          inlineFiles.push({
            vpath: it.vpath,
            dir: it.dir,
            relPath: it.relPath,
            size: it.size,
            sha256: it.sha256
          });
        } else if (it.kind === 'blob') {
          blobFiles.push({
            vpath: it.vpath,
            dir: it.dir,
            relPath: it.relPath,
            blob: it.blob,
            size: it.size,
            sha256: it.sha256
          });
        }
      }
    }
  }

  const totalFiles = 1 + parsed.entries.length;
  const controlFrameBytes = computeControlFrameBytes(
    parsed.evalConfigBytes,
    parsed.entries,
    options?.revision ?? MAX_U64_REVISION
  );

  return Object.freeze({
    schema: parsed.schema,
    schemaVersion: parsed.schemaVersion,
    entry: parsed.entrySummary,
    entrySummary: parsed.entrySummary,
    directories: parsed.directories.map((d) => ({
      id: d.id,
      kind: d.kind,
      path: d.path,
      fileCount: d.items.length
    })),
    remoteOrigins: [...remoteOriginSet].sort(),
    remoteFiles,
    inlineFiles,
    blobFiles,
    localDirs,
    hasLocal: localDirs.length > 0,
    hasRemote: remoteFiles.length > 0,
    hasBlobs: blobFiles.length > 0,
    totalFiles,
    totalBytes,
    evalConfigBytes: parsed.evalConfigBytes,
    controlFrameBytes
  });
}

export function assertWasmQuotas(inspection) {
  if (inspection.evalConfigBytes > MAX_CONFIG_BYTES) {
    fail(`eval_config exceeds ${MAX_CONFIG_BYTES} bytes`, 'ENVELOPE_QUOTA');
  }
  if (inspection.totalFiles > MAX_WORKSPACE_FILES) {
    fail(`Workspace file count ${inspection.totalFiles} exceeds limit ${MAX_WORKSPACE_FILES}`, 'ENVELOPE_QUOTA');
  }
  if (inspection.totalBytes > MAX_WORKSPACE_BYTES) {
    fail(`Workspace size ${inspection.totalBytes} B exceeds limit ${MAX_WORKSPACE_BYTES} B`, 'ENVELOPE_QUOTA');
  }
  if (inspection.controlFrameBytes > MAX_CONTROL_BYTES) {
    fail(
      `Wasm file index control frame ${inspection.controlFrameBytes} B exceeds limit ${MAX_CONTROL_BYTES} B`,
      'ENVELOPE_QUOTA'
    );
  }
}

export async function sha256Hex(bytes) {
  const buf = bytes instanceof Uint8Array ? bytes : utf8.encode(String(bytes));
  const digest = await globalThis.crypto.subtle.digest('SHA-256', buf);
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
}

async function fetchBoundedBytes(url, maxBytes, { fetchImpl, signal, label }) {
  if (typeof fetchImpl !== 'function') fail('Fetch API is unavailable', 'ENVELOPE_NETWORK');
  let response;
  try {
    response = await fetchImpl(url, {
      method: 'GET',
      mode: 'cors',
      credentials: 'omit',
      redirect: 'error',
      cache: 'no-store',
      ...(signal ? { signal } : {})
    });
  } catch (e) {
    fail(`Failed to fetch ${label}: ${e?.message || e}`, 'ENVELOPE_NETWORK');
  }
  if (!response || !response.ok || response.redirected || response.type === 'opaque') {
    fail(`Remote fetch rejected for ${label} (status ${response?.status ?? 'unknown'})`, 'ENVELOPE_NETWORK');
  }
  // CORS exposes Content-Length by default but hides Content-Encoding unless explicitly exposed.
  // Only apply the Content-Length precheck when identity encoding is known (non-CORS or explicit 'identity').
  const encoding = response.headers?.get?.('content-encoding')?.trim().toLowerCase() ?? '';
  const isKnownIdentity = encoding === 'identity' || (!encoding && response.type !== 'cors');
  const cl = isKnownIdentity ? response.headers?.get?.('content-length') : null;
  if (cl != null && cl.trim() !== '') {
    const trimmed = cl.trim();
    if (!SAFE_UINT_RE.test(trimmed)) fail(`Invalid Content-Length for ${label}`, 'ENVELOPE_NETWORK');
    const declared = Number(trimmed);
    if (!Number.isSafeInteger(declared) || declared > maxBytes) {
      try {
        await response.body?.cancel?.();
      } catch {}
      fail(`Remote response for ${label} exceeds declared size limit (${maxBytes} B)`, 'ENVELOPE_INTEGRITY');
    }
  }
  if (response.body && typeof response.body.getReader === 'function') {
    const reader = response.body.getReader();
    const chunks = [];
    let received = 0;
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        const chunk =
          value instanceof Uint8Array
            ? value
            : new Uint8Array(value.buffer ?? value, value.byteOffset ?? 0, value.byteLength ?? value.length);
        received += chunk.byteLength;
        if (received > maxBytes) {
          await reader.cancel().catch(() => {});
          fail(`Remote stream for ${label} exceeded size limit (${maxBytes} B)`, 'ENVELOPE_INTEGRITY');
        }
        chunks.push(chunk);
      }
    } finally {
      reader.releaseLock?.();
    }
    const out = new Uint8Array(received);
    let offset = 0;
    for (const c of chunks) {
      out.set(c, offset);
      offset += c.byteLength;
    }
    return out;
  }
  const ab = await response.arrayBuffer();
  if (ab.byteLength > maxBytes) {
    fail(`Remote response for ${label} exceeded size limit (${maxBytes} B)`, 'ENVELOPE_INTEGRITY');
  }
  return new Uint8Array(ab);
}

export async function fetchEnvelopeManifest(rawUrl, { fetchImpl = globalThis.fetch, signal, allowedOrigins = null } = {}) {
  const url = validatePublicHttpsUrl(rawUrl, allowedOrigins);
  const bytes = await fetchBoundedBytes(url.href, MAX_WEB_MANIFEST_BYTES, {
    fetchImpl,
    signal,
    label: url.href
  });
  let text;
  try {
    text = utf8Fatal.decode(bytes);
  } catch {
    fail('Remote envelope manifest is not valid UTF-8', 'ENVELOPE_INVALID');
  }
  return { url, text };
}

export async function materializeEnvelope(text, options = {}) {
  const mode = options?.mode;
  if (mode !== 'web' && mode !== 'embed') {
    fail(`Unsupported materialization mode "${String(mode)}"`, 'ENVELOPE_MODE');
  }
  const parsed = typeof text === 'string' ? parseEnvelope(text) : text;
  const inspection = inspectEnvelope(parsed, { revision: options?.revision });

  // Strict mode isolation BEFORE any network fetch, attachment read, or disk touch.
  if (inspection.hasLocal) {
    fail(`Local path/allow directories are forbidden in ${mode} mode`, 'ENVELOPE_MODE');
  }
  if (mode === 'web') {
    if (inspection.hasBlobs) {
      fail('Blob attachments are forbidden in web mode', 'ENVELOPE_MODE');
    }
    for (const rf of inspection.remoteFiles) {
      validatePublicHttpsUrl(rf.src, options.allowedOrigins ?? null);
    }
  } else {
    if (inspection.hasRemote) {
      fail('Remote src URLs are forbidden in embed mode', 'ENVELOPE_MODE');
    }
  }

  // Enforce Wasm hard quotas before any I/O.
  assertWasmQuotas(inspection);

  const files = Object.create(null);
  files['eval-config.json'] = parsed.evalConfig;

  let attachmentSnapshots = null;
  if (mode === 'embed') {
    const rawAttachments = options.attachments === undefined ? {} : options.attachments;
    if (!isPlainObject(rawAttachments)) {
      fail('Embed attachments must be a plain object', 'ENVELOPE_MODE');
    }
    const expectedBlobIds = new Set(inspection.blobFiles.map((b) => b.blob));
    const providedKeys = Object.keys(rawAttachments);
    if (providedKeys.length !== expectedBlobIds.size) {
      fail(
        `Embed attachment count mismatch: expected ${expectedBlobIds.size}, got ${providedKeys.length}`,
        'ENVELOPE_MODE'
      );
    }
    attachmentSnapshots = new Map();
    let totalAttachBytes = 0;
    for (const key of providedKeys) {
      if (!expectedBlobIds.has(key)) {
        fail(`Unexpected embed attachment "${key}" not referenced by envelope`, 'ENVELOPE_MODE');
      }
      const val = rawAttachments[key];
      if (!isArrayBuffer(val)) {
        fail(`Embed attachment "${key}" must be an ArrayBuffer`, 'ENVELOPE_MODE');
      }
      totalAttachBytes += val.byteLength;
      if (totalAttachBytes > MAX_WORKSPACE_BYTES) {
        fail(`Embed attachments total ${totalAttachBytes} B exceeds limit ${MAX_WORKSPACE_BYTES} B`, 'ENVELOPE_QUOTA');
      }
      attachmentSnapshots.set(key, new Uint8Array(val).slice());
    }
    for (const id of expectedBlobIds) {
      if (!attachmentSnapshots.has(id)) {
        fail(`Missing required embed attachment "${id}"`, 'ENVELOPE_MODE');
      }
    }
  }

  const fetchImpl = options.fetchImpl ?? globalThis.fetch;
  let actualTotalBytes = parsed.evalConfigBytes;

  for (const entry of parsed.entries) {
    if (entry.kind === 'text') {
      const bytes = utf8.encode(entry.text);
      if (bytes.byteLength !== entry.size) {
        fail(`Size mismatch for "${entry.vpath}": expected ${entry.size}, got ${bytes.byteLength}`, 'ENVELOPE_INTEGRITY');
      }
      const actualHash = await sha256Hex(bytes);
      if (actualHash !== entry.sha256) {
        fail(`SHA-256 mismatch for "${entry.vpath}"`, 'ENVELOPE_INTEGRITY');
      }
      actualTotalBytes += bytes.byteLength;
      files[entry.vpath] = entry.text;
    } else if (entry.kind === 'blob') {
      const bytes = attachmentSnapshots.get(entry.blob);
      if (!bytes) fail(`Missing required embed attachment "${entry.blob}"`, 'ENVELOPE_MODE');
      if (bytes.byteLength !== entry.size) {
        fail(`Size mismatch for "${entry.vpath}": expected ${entry.size}, got ${bytes.byteLength}`, 'ENVELOPE_INTEGRITY');
      }
      const actualHash = await sha256Hex(bytes);
      if (actualHash !== entry.sha256) {
        fail(`SHA-256 mismatch for "${entry.vpath}"`, 'ENVELOPE_INTEGRITY');
      }
      actualTotalBytes += bytes.byteLength;
      files[entry.vpath] = bytes;
    } else if (entry.kind === 'src') {
      const bytes = await fetchBoundedBytes(entry.src, entry.size, {
        fetchImpl,
        signal: options.signal,
        label: entry.vpath
      });
      if (bytes.byteLength !== entry.size) {
        fail(`Size mismatch for "${entry.vpath}": expected ${entry.size}, got ${bytes.byteLength}`, 'ENVELOPE_INTEGRITY');
      }
      const actualHash = await sha256Hex(bytes);
      if (actualHash !== entry.sha256) {
        fail(`SHA-256 mismatch for "${entry.vpath}"`, 'ENVELOPE_INTEGRITY');
      }
      actualTotalBytes += bytes.byteLength;
      files[entry.vpath] = bytes;
    }
  }

  if (actualTotalBytes > MAX_WORKSPACE_BYTES) {
    fail(`Materialized workspace size ${actualTotalBytes} B exceeds limit ${MAX_WORKSPACE_BYTES} B`, 'ENVELOPE_QUOTA');
  }

  return Object.freeze({
    evalConfig: 'eval-config.json',
    files: Object.freeze(files),
    readonly: true,
    envelope: true,
    cache: false,
    inspection
  });
}
