// The pages editor (sc-8878): CodeMirror 6 for a page's Markdown, bundled into plugins/pages/web/editor.js by
// build.mjs. pages.js loads it when a person starts editing and drives it through `window.PagesEditor`.
import { EditorState } from "@codemirror/state";
import { EditorView, keymap, lineNumbers, highlightActiveLine, drawSelection, placeholder } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { parser as markdownParser, GFM } from "@lezer/markdown";
import { Language, LanguageSupport, defineLanguageFacet, syntaxHighlighting, HighlightStyle, indentOnInput } from "@codemirror/language";
import { searchKeymap, highlightSelectionMatches } from "@codemirror/search";
import { tags as t } from "@lezer/highlight";

// Markdown with GitHub's extensions (tables, task lists, strikethrough, autolinks), as the pages service renders it.
// Built from the parser itself rather than @codemirror/lang-markdown, which brings HTML, CSS and JavaScript parsers
// for code blocks (four times the size).
const markdownLanguage = new Language(
  defineLanguageFacet({ commentTokens: { block: { open: "<!--", close: "-->" } } }),
  markdownParser.configure(GFM),
  [],
  "markdown",
);
const markdown = () => new LanguageSupport(markdownLanguage);

// Colours come from the page's own tokens, so light and dark follow the page.
const style = HighlightStyle.define([
  { tag: t.heading, fontWeight: "700", color: "var(--color-ink)" },
  { tag: t.strong, fontWeight: "700" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strikethrough, textDecoration: "line-through" },
  { tag: [t.link, t.url], color: "var(--color-accent)" },
  { tag: t.monospace, fontFamily: "var(--font-mono)", color: "var(--color-important)" },
  { tag: [t.processingInstruction, t.meta, t.contentSeparator], color: "var(--color-ink-3)" },
  { tag: t.quote, color: "var(--color-ink-2)" },
  { tag: t.list, color: "var(--color-ink-2)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", fontSize: "1rem", backgroundColor: "var(--color-surface)", color: "var(--color-ink)" },
  ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "1.6" },
  ".cm-content": { padding: "var(--space-sm) 0", caretColor: "var(--color-ink)" },
  ".cm-line": { padding: "0 var(--space-sm)" },
  ".cm-gutters": { backgroundColor: "var(--color-surface-2)", color: "var(--color-ink-3)", borderRight: "1px solid var(--color-rule)" },
  ".cm-activeLine": { backgroundColor: "color-mix(in oklch, var(--color-accent-soft) 45%, transparent)" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "var(--color-accent-soft)" },
  "&.cm-focused": { outline: "none" },
  ".cm-cursor": { borderLeftColor: "var(--color-ink)" },
  ".cm-flash": { backgroundColor: "var(--color-warn-soft)", transition: "background-color 1s" },
});

/**
 * An editor in `parent` holding `doc`. `onChange(text)` after each change, `onSave()` on Ctrl/Cmd-S.
 *
 * It lives in a shadow root of `parent`: there CodeMirror adds its styles as constructed style sheets, which the
 * pages site's content security policy allows, where in the document it would add a `<style>` element the policy
 * refuses. The page's colour tokens still reach it (custom properties inherit into a shadow root).
 */
export function create(parent, { doc, onChange, onSave, label }) {
  const root = parent.shadowRoot || parent.attachShadow({ mode: "open" });
  const view = new EditorView({
    parent: root,
    root,
    state: EditorState.create({
      doc,
      extensions: [
        lineNumbers(),
        history(),
        drawSelection(),
        indentOnInput(),
        highlightActiveLine(),
        highlightSelectionMatches(),
        EditorView.lineWrapping,
        markdown(),
        syntaxHighlighting(style),
        theme,
        placeholder("# The page's title\n\nWhat it shows…"),
        keymap.of([
          { key: "Mod-s", preventDefault: true, run: () => { onSave?.(); return true; } },
          indentWithTab,
          ...defaultKeymap,
          ...historyKeymap,
          ...searchKeymap,
        ]),
        EditorView.updateListener.of((u) => { if (u.docChanged) onChange?.(u.state.doc.toString()); }),
        EditorView.contentAttributes.of({ "aria-label": label || "The page's Markdown" }),
      ],
    }),
  });
  return {
    view,
    getText: () => view.state.doc.toString(),
    /** Replaces the whole text (a merge), keeping the cursor near where it was. */
    setText(text) {
      const head = Math.min(view.state.selection.main.head, text.length);
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text }, selection: { anchor: head } });
    },
    /** Inserts `text` at the cursor (a picture's link). */
    insert(text) {
      const { from, to } = view.state.selection.main;
      view.dispatch({ changes: { from, to, insert: text }, selection: { anchor: from + text.length } });
      view.focus();
    },
    /** Puts the cursor at byte offset `at` of the UTF-8 text and scrolls it into the middle. */
    revealByte(at) {
      const text = view.state.doc.toString();
      const enc = new TextEncoder();
      let bytes = 0;
      let i = 0;
      for (; i < text.length && bytes < at; i++) {
        const c = text.codePointAt(i);
        bytes += enc.encode(String.fromCodePoint(c)).length;
        if (c > 0xffff) i++;
      }
      const line = view.state.doc.lineAt(i);
      view.dispatch({ selection: { anchor: i }, effects: EditorView.scrollIntoView(i, { y: "center" }) });
      view.focus();
      return line.number;
    },
    focus: () => view.focus(),
    destroy: () => view.destroy(),
  };
}
