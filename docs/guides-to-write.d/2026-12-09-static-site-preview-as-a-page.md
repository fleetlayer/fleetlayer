## A static site preview loads unstyled, and its inner pages answer 404

- **What it is:** an agent copies a built static site (an Astro blog preview) into a page folder. The front page
  shows with no styles, because Astro puts its CSS in `_astro/`, and names starting with `_` are private in pages, as
  they are in Jekyll and GitHub Pages. `…/blog/post/` answers "Not here" because a folder URL inside a page had no
  index. Links like `/_astro/a.css` leave the page altogether when the site was built for the root of a domain. The
  workaround agents found was renaming `_astro` to `assets` and linking `…/index.html` by hand.
- **How it was solved:** an empty `.nojekyll` at the top of the page folder makes it a static site, whose `_`
  folders are served; GitHub Pages reads the same file, and Docusaurus writes one. A folder URL serves its
  `index.html`, and redirects to its slash. The site is built with its base path set to the page's address (Astro's
  `base`, Hugo's `baseURL`). `fleetlayer pages push` sends `.nojekyll` and the `_` files too. Scripts stay off in
  pages, which share one origin; a site that needs them is an app.
- **Where it lives now:** `plugins/pages/src/space.rs` (`open_page_file`), `receive.rs`, the CLI's `pages.rs`;
  docs/plugins/pages.md ("A static site") and the pages skill. It belongs in a guide on showing people what agents
  build: previews of sites, mock-ups and apps.
