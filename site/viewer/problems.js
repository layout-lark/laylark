// The Problems panel: each problem of the last build with its code, message and source
// location; a click on the location shows that line. The banner over the drawing says when
// the layout shown is not of the texts applied.

import {st, $, el} from './state.js';
import {fileLabel} from './source-pane.js';
import {showBottom} from './panels.js';
import {extractWarnings, renderWarningsInto} from './warnings.js';

export const KIND = {error: '基本错误', abort: '资源中止', timeout: '超时', unimplemented: '原型尚未实现',
  host: '宿主错误', cancelled: '已取消', transport: '连不上后端'};

export function locButton(loc, extra) {
  if (!loc) return el('span', '（无位置）');
  const b = el('button', fileLabel(loc.file) + ':' + loc.line + ':' + loc.col + (extra || ''), 'loc');
  b.type = 'button';
  b.addEventListener('click', () => st.pane.show(loc.file, loc.line, loc.col));
  return b;
}

export function showProblems(list) {
  st.problems = list;
  st.errLoc = list.length && list[0].loc ? list[0].loc : null;
  const box = $('problems');
  box.replaceChildren();
  $('nprob').textContent = list.length ? '(' + list.length + ')' : '';
  if (!list.length) { box.append(el('p', '没有问题。', 'hint')); return; }
  for (const p of list) {
    const row = el('div', null, 'prob');
    row.append(el('span', p.code || p.kind, 'code'), document.createTextNode((KIND[p.kind] || '') + '：' + (p.message || '')));
    if (p.loc) row.append(document.createTextNode(' '), locButton(p.loc));
    if (p.hint) row.append(el('div', '提示：' + p.hint, 'hint'));
    const extra = (p.context || []).concat(p.trace ? [p.trace] : []);
    if (extra.length) row.append(el('pre', extra.join('\n')));
    box.append(row);
  }
  showBottom('problems');
}

// Show warnings of the latest build (separate from problems; never marks the layout stale).
export function showWarnings(meta) {
  const state = extractWarnings(meta);
  st.warnings = state;
  renderWarningsInto($('warnings'), $('nwarn'), state, {
    el,
    text: s => document.createTextNode(s),
    locButton,
  });
  return state;
}

// The banner over the drawing: the layout shown is that of an earlier build.
export function showStale(problem) {
  const box = $('stale');
  st.stale = !!problem;
  if (!problem) { box.hidden = true; return; }
  box.hidden = false;
  box.textContent = (KIND[problem.kind] || '错误') + (problem.code ? ' ' + problem.code : '') + '：'
    + (st.scene ? '版图显示的是上次成功求值的结果，已过期。' : '还没有成功的求值结果。') + '详见“问题”。';
}
