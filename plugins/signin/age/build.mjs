// Bundles src/seal.js into ../web/age.js (one file the sign-in service serves to its put form), byte for byte the same
// from the lockfile: `npm ci --ignore-scripts && node build.mjs`. Commit both: the service pins the file's hash in the
// page (subresource integrity), and a test checks the pin matches.
import { build } from "esbuild";

await build({
  entryPoints: ["src/seal.js"],
  bundle: true,
  minify: true,
  format: "iife",
  target: ["es2022"],
  legalComments: "eof",
  outfile: "../web/age.js",
  banner: { js: "/* The put form's sealing: typage (age-encryption, BSD-3-Clause, Filippo Valsorda) and @noble/@scure (MIT, Paul Miller), bundled by plugins/signin/age/build.mjs. Licences: NOTICE. */" },
});
