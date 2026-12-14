// Build warnings of laylark-build-result/1 (viewer/protocol.md): optional top-level
// `warnings` array, separated from `problems`, kept in dynamic evaluation order without
// deduplication. Omitting the key (older backends) is distinct from an empty array `[]`:
// an omitted key never claims that warnings were collected. No DOM: tested with node.

export const EMPTY_WARNINGS = Object.freeze({supported: false, items: Object.freeze([])});

function normLoc(loc) {
  if (!loc || typeof loc !== 'object' || typeof loc.file !== 'string') return null;
  return {file: loc.file, line: Number(loc.line) || 0, col: Number(loc.col) || 0};
}

// Extract normalized warning state from a laylark-build-result/1 meta object.
// Preserves dynamic order and duplicates; returns {supported: false, items: []} when the
// `warnings` key is absent or not an array.
export function extractWarnings(meta) {
  if (!meta || typeof meta !== 'object' || !Object.hasOwn(meta, 'warnings') || !Array.isArray(meta.warnings)) {
    return {supported: false, items: []};
  }
  const items = [];
  for (const w of meta.warnings) {
    if (!w || typeof w !== 'object') continue;
    items.push({
      severity: typeof w.severity === 'string' ? w.severity : 'warning',
      code: typeof w.code === 'string' ? w.code : 'warning',
      message: typeof w.message === 'string' ? w.message : String(w.message ?? ''),
      loc: normLoc(w.loc),
      previous_loc: normLoc(w.previous_loc),
    });
  }
  return {supported: true, items};
}

export function warningBadge(state) {
  return state && state.supported && state.items.length ? '(' + state.items.length + ')' : '';
}

export function warningEmptyHint(state) {
  if (!state || !state.supported) return '后端未提供告警信息（可能为旧版后端，不代表无告警）。';
  return '没有告警。';
}

export function warningStatusText(state) {
  return state && state.supported && state.items.length ? '告警 ' + state.items.length + ' 条' : '';
}

// Render warning state into `box` and `badge` using text-only DOM factories ({el, text,
// locButton}). All strings enter as textContent / Text nodes only.
export function renderWarningsInto(box, badge, state, {el, text, locButton}) {
  box.replaceChildren();
  badge.textContent = warningBadge(state);
  if (!state || !state.supported || !state.items.length) {
    box.append(el('p', warningEmptyHint(state), 'hint'));
    return;
  }
  for (const w of state.items) {
    const row = el('div', null, 'prob warn');
    row.append(el('span', w.code, 'code'), text('：' + w.message));
    if (w.loc) row.append(text(' '), locButton(w.loc));
    if (w.previous_loc) {
      const prev = el('div', null, 'hint');
      prev.append(text('先前声明：'), locButton(w.previous_loc));
      row.append(prev);
    }
    box.append(row);
  }
}
