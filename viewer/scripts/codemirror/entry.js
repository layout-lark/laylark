import { EditorState, EditorSelection, Compartment, Prec, StateField, StateEffect } from '@codemirror/state';
import {
  EditorView,
  Decoration,
  keymap,
  lineNumbers,
  highlightActiveLine,
  highlightActiveLineGutter,
  drawSelection,
  highlightSpecialChars,
  rectangularSelection,
  crosshairCursor
} from '@codemirror/view';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import { syntaxHighlighting, bracketMatching, indentOnInput } from '@codemirror/language';
import { python } from '@codemirror/lang-python';
import {
  search,
  searchKeymap,
  highlightSelectionMatches,
  openSearchPanel,
  closeSearchPanel,
  searchPanelOpen,
  gotoLine
} from '@codemirror/search';
import { classHighlighter } from '@lezer/highlight';
import { __styleModules } from 'style-mod';

// Eagerly construct static extension singletons so every StyleModule class name
// is allocated deterministically at module load time and matches workbench.css.
export const baseExtensions = [
  lineNumbers(),
  highlightActiveLineGutter(),
  highlightSpecialChars(),
  history(),
  drawSelection(),
  indentOnInput(),
  bracketMatching(),
  rectangularSelection(),
  crosshairCursor(),
  highlightActiveLine(),
  highlightSelectionMatches(),
  search({ top: false }),
  syntaxHighlighting(classHighlighter),
  keymap.of([...searchKeymap, ...defaultKeymap, ...historyKeymap, indentWithTab])
];

export const pythonExtension = python();

export {
  EditorState,
  EditorSelection,
  EditorView,
  Decoration,
  Compartment,
  Prec,
  StateField,
  StateEffect,
  keymap,
  openSearchPanel,
  closeSearchPanel,
  searchPanelOpen,
  gotoLine,
  __styleModules
};
