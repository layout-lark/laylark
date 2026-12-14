// A question in a modal dialog: ask(title, text, [{id, label, primary?}]) resolves to the id
// of the button chosen, or null when the dialog is closed with Escape.

import {el} from './state.js';

export function ask(title, text, buttons) {
  return new Promise(resolve => {
    const d = el('dialog', null, 'ask');
    d.append(el('h2', title), el('p', text));
    const row = el('div', null, 'ask-buttons');
    for (const b of buttons) {
      const btn = el('button', b.label, b.primary ? 'primary' : null);
      btn.type = 'button';
      btn.addEventListener('click', () => { d.close(b.id); });
      row.append(btn);
    }
    d.append(row);
    d.addEventListener('close', () => { d.remove(); resolve(d.returnValue || null); });
    document.body.append(d);
    d.showModal();
    const first = row.querySelector('.primary') || row.querySelector('button');
    if (first) first.focus();
  });
}
