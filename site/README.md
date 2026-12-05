# fleetlayer.ai

The site: a homepage and the docs, built with [Astro](https://astro.build) and
[Starlight](https://starlight.astro.build) from the repo's `docs/` folder, the one source of truth.

```sh
cd site
npm ci
npm run dev      # http://localhost:4321
npm run build    # dist/
npm run check    # fails on broken internal links, and on a page missing its title, description, canonical link,
                 # preview tags or sitemap entry, or sharing a title (scripts/check-seo.mjs)
npm test         # the blog's rules
```

- **A new doc** goes in `docs/` as plain Markdown starting with a `# Title` line (no frontmatter), and gets a line in
  `site.config.mjs` (its sidebar group). The build warns about any doc that isn't listed there or in `unpublished`.
- **Links between docs** stay relative (`../access-control.md`), so they work on GitHub too; the build rewrites them.
- **Every page is also Markdown** at its address plus `.md`, and `/llms.txt` and `/llms-full.txt` list and hold them
  all (`scripts/sync-docs.mjs`).
- **The homepage** is `src/pages/index.astro`, and its Markdown twin for agents is `src/homepage.md`: change both.
- **The blog**: `src/content/blog/<slug>.md` is the post at `/blog/<slug>/` (the file name is its address: lowercase
  words and hyphens). Front matter: `title`, `description` (one or two sentences, shown on /blog/, in the feed and in
  llms.txt), `date` (`YYYY-MM-DD`) and `author` are required; `image` names a PNG or JPG in the post's folder for its
  link preview (the site's banner otherwise). Images and files go in `src/content/blog/<slug>/` and are linked by name
  (`![The session list](sessions.webp)`). `draft: true` keeps a post off the site: `npm run dev` shows drafts, and so
  does a build with `FLEETLAYER_BLOG_DRAFTS=1`. A published post with `[TODO` in it fails the build, so a fact still
  to check keeps it a draft. The build adds the post's Markdown copy (`/blog/<slug>.md`), the Atom feed
  (`/blog/feed.xml`), its line in llms.txt and the sitemap. With no published posts there's no /blog/ and no footer
  link. Link pages by their site address (`/docs/guides/laptop/`, `/phone/`): the Markdown copy points docs and posts at
  their `.md` copies, and the product pages, which have none, at the page. Rules: `scripts/blog.mjs`.
- **Deploys**: `.github/workflows/site.yml` builds and checks on every pull request and push, and deploys pushes to
  main to Cloudflare Workers (static assets, `wrangler.jsonc`).
- One script from outside: Plausible's privacy-friendly analytics (no cookies), on every page. No other trackers or
  third-party scripts; fonts are self-hosted.
