// Bundles src/editor.js into ../web/editor.js (one file the pages service serves), byte for byte the same from the
// lockfile: `npm ci --ignore-scripts && node build.mjs`. Commit both.
import { build } from "esbuild";

await build({
  entryPoints: ["src/editor.js"],
  bundle: true,
  minify: true,
  format: "iife",
  globalName: "PagesEditor",
  target: ["es2020"],
  legalComments: "eof",
  outfile: "../web/editor.js",
  banner: { js: "/* The pages editor: CodeMirror 6 (MIT, Marijn Haverbeke and others), bundled by plugins/pages/editor/build.mjs. Licences: NOTICE. */" },
});
