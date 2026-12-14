// The Details panel: what is selected, where it came from (the place() call, the
// generation, its call stack) and the placements it lies in, each with its source.

import {st, $, el, li} from './state.js';
import {sourceOfHit} from './scene.js';
import {source, instTarget, definitionOf} from './selection.js';
import {locButton} from './problems.js';
import {layerLabel} from './layers.js';
import {showBottom} from './panels.js';

const KINDNAME = {el: '图形', text: '文字', box: '放置（画成外框）', inst: '放置'};

export function showInfo(hit) {
  const box = $('info');
  box.replaceChildren();
  if (!hit || !st.scene) {
    box.append(el('p', (st.mode === 'level'
      ? '层次选择：点击只选当前层次自己的图形和直接放置；选中放置时左边跳到它的 @cell 定义。双击或 Enter 原位下钻，Ctrl+双击或 Shift+Enter 单独进入，Backspace 返回。'
      : '穿透选择：点击版图中的图形，左边跳到产生它的 place() 那一行；重叠时在同一处再点一次切换到下一个。')
      + '把光标放在源码的一行上，右边高亮这一行放下的图形；放在 @cell 定义上，标出它在当前层次的放置。'
      + '拖动平移，滚轮缩放，右键拖框放大，F 适应当前层次，H 切换选择方式，? 看全部快捷键，Esc 取消选择。'
      + (st.shell && st.shell.canBuild ? '要改源码，按“编辑”（Ctrl+E）；退出编辑时按改动重算。' : ''), 'hint'));
    return;
  }
  showBottom('info');
  const S = st.scene.structs, L = st.scene.layers, s = source(sourceOfHit(st.scene, hit));
  let head = KINDNAME[hit.kind] + ' · 结构 ' + S[hit.si].name;
  if (hit.kind === 'inst') {
    const r = S[hit.si].refs[hit.ri], c = S[r.s];
    head = '放置 · ' + c.name + (c.external ? '（外部 GDS）' : c.cell ? '（@cell ' + c.cell + '）' : '') + ' · 在 ' + S[hit.si].name + ' 中';
    if (r.cols) head += ' · 阵列 ' + r.cols + ' 列 × ' + r.rows + ' 行';
  } else if (hit.kind !== 'box') head += ' · 层 ' + layerLabel(L[hit.li]);
  if (hit.kind === 'text') head += ' · “' + (S[hit.si].texts.find(t => t[4] === hit.el) || [])[3] + '”';
  box.append(el('h2', head));
  if (st.hits.length > 1) box.append(el('p', '此处有 ' + st.hits.length + ' 个对象，当前第 ' + (st.hitIdx + 1) + ' 个；在同一处再点一次切换。', 'hint'));
  if (hit.kind === 'inst') instInfo(box, hit);
  box.append(el('h3', '来源'));
  const src = el('ol');
  if (s.kind === 'external' && hit.kind !== 'inst') {
    src.append(li('外部 GDS ', el('span', s.external_path, 'mono'), ' 中的结构 ', el('span', s.original_strname, 'mono')));
    src.append(li('由 gds_file() 引入：', locButton(s.loc)));
  } else if (s.kind === 'pin') {
    src.append(li('pin ', el('span', String(s.pin), 'mono'), ' 的放置：', locButton(s.loc), '（本代第 ' + (s.place_seq + 1) + ' 次 place）'));
    src.append(li('render_pin 里画出它的 place()：', locButton(s.render_loc)));
  } else if (s.loc) {
    src.append(li('place()：', locButton(s.loc), '（本代第 ' + (s.place_seq + 1) + ' 次 place）'));
  } else src.append(li('来源未记录'));
  if (s.gen_id) src.append(li('所在生成：' + s.gen_id + '，@cell ' + s.cell + ' → 结构 ' + s.struct));
  box.append(src);
  if (s.stack && s.stack.length) {
    box.append(el('h3', '生成调用栈'));
    const ol = el('ol');
    for (const f of s.stack) {
      if (f.kind === 'entry') ol.append(li('@entry ' + f.name));
      else ol.append(li('@cell ' + f.name + '（结构 ' + f.struct + '），调用于 ', locButton(f.loc)));
    }
    box.append(ol);
  }
  box.append(el('h3', '放置路径'));
  const ip = el('ol');
  for (const seg of hit.path) {
    if (seg.ri == null) { ip.append(li((st.level.entered.length ? '打开的结构 ' : '输出根 ') + S[seg.si].name)); continue; }
    const r = S[seg.si].refs[seg.ri], rs = source(r.src);
    const idx = seg.i != null ? '，阵列元素 (' + seg.i + ', ' + seg.j + ')' : seg.array ? '，整个阵列 ' + r.cols + '×' + r.rows : '';
    ip.append(li(S[r.s].name + idx + '，在 ' + S[seg.si].name + ' 中由 ', locButton(rs.loc), ' 放置'));
  }
  box.append(ip);
}

// What a placement selected whole places: the element of an array clicked, where the
// structure was defined, and how to go into it.
function instInfo(box, hit) {
  const S = st.scene.structs, r = S[hit.si].refs[hit.ri], c = S[instTarget(hit)], d = definitionOf(c);
  if (r.cols) box.append(el('p', '整个阵列已选中；点在第 ' + hit.i + ' 列、第 ' + hit.j + ' 行的元素上（从 0 数）。', 'hint'));
  box.append(el('h3', '定义'));
  const ol = el('ol');
  if (c.external) {
    ol.append(li('外部 GDS ', el('span', c.external_path || '?', 'mono'), ' 中的结构 ', el('span', c.original_strname || c.name, 'mono')));
    if (c.external_loc) ol.append(li('由 gds_file() 引入：', locButton(c.external_loc)));
  } else if (d) ol.append(li('@cell ' + c.cell + '：', locButton(d.loc), c.cell_package ? '（包 ' + c.cell_package.join(' ') + '）' : ''));
  else ol.append(li('定义位置未记录'));
  box.append(ol);
  box.append(el('p', '双击或 Enter 原位下钻' + (r.cols ? '到所点的元素' : '') + '，Ctrl+双击或 Shift+Enter 单独进入 ' + c.name + '。', 'hint'));
}
