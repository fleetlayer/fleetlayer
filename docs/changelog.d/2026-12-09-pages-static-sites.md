- **Pages serve a built static site** (sc-9192). A folder inside a page (`…/blog/post/`) shows its `index.html`, and
  one named without its slash is redirected to it. A page with an empty `.nojekyll` at its top serves its `_` folders
  (Astro's `_astro/`), which stay private everywhere else, and `fleetlayer pages push` sends them. Scripts still
  never run in pages: a site that needs them is an app.
