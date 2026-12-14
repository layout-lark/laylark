// The selection mode switch and the list of shortcuts (the ? key or the ? button).

import {st, $, el} from './state.js';
import {select} from './selection.js';
import {showInfo} from './details.js';

export const SHORTCUTS = [
  ['版图', [
    ['拖动', '平移'],
    ['滚轮、双指', '缩放'],
    ['右键拖框', '放大到框内'],
    ['F', '适应当前显示的层次（焦点在只读源码里也可以）'],
    ['单击', '选择；同一处再点一次切换到下一个'],
    ['Esc', '取消选择'],
  ]],
  ['层次', [
    ['H', '切换选择方式：穿透（任意层次的图形）、层次（当前层次的图形与直接放置）'],
    ['双击', '原位下钻到指针下的放置：视图不动，其余变暗'],
    ['Ctrl+双击、Shift+双击', '进入：单独显示指针下的放置所放的结构'],
    ['Enter', '原位下钻到选中的放置'],
    ['Shift+Enter', '进入选中的放置'],
    ['Backspace、Alt+↑', '返回上一层；也可点版图上方的路径'],
  ]],
  ['源码', [
    ['Ctrl+E', '进入或退出编辑；退出时按改动重算'],
    ['Ctrl+Enter', '编辑时：应用并退出；否则重算'],
    ['Ctrl+S', '保存有改动的文件'],
    ['?', '本快捷键一览'],
  ]],
];

export function setMode(mode) {
  st.mode = mode;
  const b = $('mode');
  b.textContent = mode === 'level' ? '层次选择' : '穿透选择';
  b.setAttribute('aria-pressed', String(mode === 'level'));
  b.title = (mode === 'level' ? '层次：只选当前层次的图形与直接放置' : '穿透：选任意层次的图形') + '；点击切换（H）';
  st.hits = []; st.lastClick = null;
  if (st.sel) select(null); else showInfo(null);
}

export const toggleMode = () => setMode(st.mode === 'level' ? 'deep' : 'level');

let open = null;
export function showShortcuts() {
  if (open) { open.close(); return; }
  const d = el('dialog', null, 'ask keys');
  d.append(el('h2', '快捷键'));
  const t = el('table');                  // one table, so the columns line up
  for (const [group, rows] of SHORTCUTS) {
    const h = el('tr'), th = el('th', group, 'group');
    th.colSpan = 2; h.append(th); t.append(h);
    for (const [k, what] of rows) {
      const tr = el('tr');
      tr.append(el('th', k), el('td', what));
      t.append(tr);
    }
  }
  d.append(t);
  const row = el('div', null, 'ask-buttons'), ok = el('button', '关闭', 'primary');
  ok.type = 'button';
  ok.addEventListener('click', () => d.close());
  row.append(ok);
  d.append(row);
  d.addEventListener('close', () => { d.remove(); open = null; });
  document.body.append(d);
  open = d;
  d.showModal();
  ok.focus();
}
