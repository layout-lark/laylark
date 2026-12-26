// CSP-safe style-mod replacement derived from style-mod@4.1.5 (MIT License;
// Copyright (C) 2018 by Marijn Haverbeke and others; see viewer/THIRD_PARTY_NOTICES.txt).
// All CSS rules are pre-extracted into viewer/ui/workbench.css so runtime
// StyleModule.mount() never injects <style> elements under `style-src 'self'`.
let count = 0;

function splitSelector(selector) {
  if (/^@/.test(selector)) return [selector];
  const result = [];
  let depth = 0,
    inStr = null,
    lastNonSpace = 0,
    cut = 0;
  for (let i = 0; i < selector.length; i++) {
    const next = selector[i];
    if (next == '\\') i++;
    else if (next == '"' || next == "'") {
      if (next == inStr) inStr = false;
      else if (!inStr) inStr = next;
    } else if ((next == '[' || next == '(') && !inStr) depth++;
    else if ((next == ']' || next == ')') && !inStr) depth--;
    else if (next == ',' && !depth && !inStr) {
      result.push(selector.slice(cut, lastNonSpace));
      cut = i + 1;
    }
    if (/\S/.test(next)) lastNonSpace = i + 1;
    else if (i == cut) cut++;
  }
  result.push(selector.slice(cut, lastNonSpace));
  return result;
}

export const __styleModules = [];

export class StyleModule {
  constructor(spec, options) {
    this.rules = [];
    const { finish } = options || {};
    function render(selectors, spec, target, isKeyframes) {
      const local = [];
      const isAt = /^@(\w+)\b/.exec(selectors[0]);
      const keyframes = isAt && isAt[1] == 'keyframes';
      if (isAt && spec == null) return target.push(selectors[0] + ';');
      for (const prop in spec) {
        const value = spec[prop];
        if (/&/.test(prop)) {
          render(
            prop
              .split(/,\s*/)
              .map((part) => selectors.map((sel) => part.replace(/&/, sel)))
              .reduce((a, b) => a.concat(b)),
            value,
            target
          );
        } else if (value && typeof value == 'object') {
          if (!isAt) throw new RangeError('Invalid style property ' + prop);
          render(splitSelector(prop), value, local, keyframes);
        } else if (value != null) {
          const cssProp = !/^--/.test(prop)
            ? prop.replace(/_.*/, '').replace(/[A-Z]/g, (l) => '-' + l.toLowerCase())
            : prop;
          local.push(cssProp + ': ' + value + ';');
        }
      }
      if (local.length || keyframes) {
        target.push(
          (finish && !isAt && !isKeyframes ? selectors.map(finish) : selectors).join(', ') +
            ' {' +
            local.join(' ') +
            '}'
        );
      }
    }
    for (const prop in spec) render(splitSelector(prop), spec[prop], this.rules);
    __styleModules.push(this);
  }
  getRules() {
    return this.rules.join('\n');
  }
  static newName() {
    count += 1;
    return 'cm-s' + count.toString(36);
  }
  static mount() {}
}
