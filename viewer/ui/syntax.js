// Syntax colouring of Laylark source (Starlark-like) for the source pane: per line, the
// pieces of text and their classes. No DOM: tested with node.

const KW = new Set(('and as assert async await break class continue def del elif else except finally ' +
  'for from global if import in is lambda laylark_0_2 load nonlocal not or pass raise return try while with yield').split(' '));
const CONST = new Set(['True', 'False', 'None', 'ABSTRACT', 'DBU', 'GRID', 'um', 'nm', 'mm']);
const TYPE = new Set((
  'bool int num str bytes list tuple dict set range ' +
  'Layer Shape Box Polygon Path Text Region RecordShape Pin Structure Placement ' +
  'LayerMap Connectivity DerivedLayer ConnectRule NetlistView Selection BaseTech'
).split(' '));
const BUILTIN = new Set((
  'abs all any enumerate fail hash len max min print repr reversed sorted type zip ' +
  'anchor arg_hash assert_connected assert_count assert_enclosure assert_inside_ring ' +
  'assert_isolated assert_keepout assert_param_match assert_space assert_symmetric assert_width ' +
  'boundary_rec box box_rec ceil chip_bounds connect connectivity derive_layer device encloses ' +
  'fixed_num_str floor gds_file grid_sites layer layer_and layer_grow layer_map layer_not layer_or layer_shrink ' +
  'name_layer name_num netlist node_rec obstruction path path_rec pin place polygon region round sel set_bbox ' +
  'sqrt_ceil sqrt_floor tech text text_rec texts trunc waiver'
).split(' '));
const TOK = new RegExp([
  /(#[^\n]*)/.source,
  /((?:[rRbBuUfF]{1,2})?(?:'''[\s\S]*?(?:'''|$)|"""[\s\S]*?(?:"""|$)|'(?:\\.|[^'\\\n])*'?|"(?:\\.|[^"\\\n])*"?))/.source,
  /(@[A-Za-z_][\w.]*)/.source,
  /((?:0[xX][\da-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|\d[\d_]*(?:\.[\d_]*)?(?:[eE][+-]?\d+)?|\.\d[\d_]*(?:[eE][+-]?\d+)?)[jJ]?)/.source,
  /([A-Za-z_]\w*)/.source,
].join('|'), 'g');

// Per line, an array of [text, class] pieces ('' is plain text).
export function highlight(text) {
  const lines = [[]];
  const push = (t, c) => t.split('\n').forEach((p, i) => {
    if (i) lines.push([]);
    if (p) lines[lines.length - 1].push([p, c]);
  });
  let last = 0, prev = '', m;
  TOK.lastIndex = 0;
  while ((m = TOK.exec(text))) {
    const gap = text.slice(last, m.index);
    if (gap) push(gap, '');
    let c = m[1] ? 'c-com' : m[2] ? 'c-str' : m[3] ? 'c-dec' : m[4] ? 'c-num' : '';
    if (m[5]) {
      const w = m[5];
      const attr = /\.\s*$/.test(gap);
      const kwarg = /[(,]\s*$/.test(gap) && /^\s*=(?!=)/.test(text.slice(TOK.lastIndex));
      c = KW.has(w) ? 'c-kw' : (prev === 'def' || prev === 'class') ? 'c-def'
        : (attr || kwarg) ? '' : CONST.has(w) ? 'c-const' : (TYPE.has(w) || BUILTIN.has(w)) ? 'c-bi' : '';
      prev = w;
    } else prev = '';
    push(m[0], c);
    last = TOK.lastIndex;
    if (m[0] === '') TOK.lastIndex++;
  }
  if (last < text.length) push(text.slice(last), '');
  return lines;
}

export function isLaylarkPath(path) {
  return !path || path === '<prelude>' || path.endsWith('.lyk');
}

export function highlightFile(path, text) {
  if (isLaylarkPath(path)) return highlight(text);
  return text.split('\n').map(t => (t ? [[t, '']] : []));
}
