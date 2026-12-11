// The explainer films: a doc's `<!-- film: … -->` line on the site and in the Markdown copy, and no film without its
// YouTube ID. Run with `npm test`.
import { test, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { FILMS, filmHtml, filmsForSite, filmsForMarkdown, watchUrl } from "./films.mjs";

const doc = ["## Standard", "", "<!-- film: everyday -->", "", "### What it is"].join("\n");
const saved = Object.fromEntries(Object.entries(FILMS).map(([k, f]) => [k, f.id]));

beforeEach(() => {
  delete process.env.FLEETLAYER_FILM_PREVIEW;
  for (const [k, id] of Object.entries(saved)) FILMS[k].id = id;
});

test("every film has a poster, a title and a length", () => {
  for (const [key, film] of Object.entries(FILMS)) {
    assert.match(film.poster, /^\/img\/films\/[a-z]+$/, key);
    assert.ok(film.title, key);
    assert.match(film.length, /^\d+:\d\d$/, key);
  }
});

test("a film with a YouTube ID becomes a link to it with our poster, and a doc's line becomes that film", () => {
  FILMS.everyday.id = "abc123XYZ_-";
  const html = filmHtml("everyday");
  assert.match(html, /^<figure class="fl-film">/);
  assert.ok(html.includes(`href="${watchUrl("abc123XYZ_-")}"`));
  assert.ok(html.includes('data-film="abc123XYZ_-"'));
  assert.ok(html.includes('aria-label="Play the video: What is Fleetlayer? (1:52)"'));
  assert.ok(html.includes('src="/img/films/everyday.webp"'));
  assert.ok(!html.includes("\n"), "one line, so Markdown leaves it alone");
  assert.equal(filmsForSite(doc), doc.replace("<!-- film: everyday -->", html));
});

test("the Markdown copy links to the film on YouTube", () => {
  FILMS.everyday.id = "abc123XYZ_-";
  assert.ok(filmsForMarkdown(doc).includes("Watch the video: [What is Fleetlayer? (1:52)](https://www.youtube.com/watch?v=abc123XYZ_-)"));
  assert.ok(!filmsForMarkdown(doc).includes("<!--"));
});

test("a film without its YouTube ID isn't published, except in a preview", () => {
  FILMS.everyday.id = null;
  assert.equal(filmHtml("everyday"), "");
  assert.ok(!filmsForSite(doc).includes("fl-film"));
  assert.ok(!filmsForMarkdown(doc).includes("Watch"));
  process.env.FLEETLAYER_FILM_PREVIEW = "1";
  assert.match(filmHtml("everyday"), /href="#" data-film=""/);
});

test("a film that doesn't exist is an error, not a silent gap", () => {
  assert.throws(() => filmsForSite("<!-- film: nope -->"), /no film called "nope"/);
  assert.throws(() => filmsForMarkdown("<!-- film: nope -->"), /no film called "nope"/);
});
