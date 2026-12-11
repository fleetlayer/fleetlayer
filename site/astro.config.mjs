import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";
import sitemap from "@astrojs/sitemap";
import { site, pages, repo, docsBase, privatePages } from "./site.config.mjs";
import { satteri } from "@astrojs/markdown-satteri";
import { loadPosts, blogFilesPlugin, feedPath } from "./scripts/blog.mjs";
import { FILM_SCRIPT } from "./scripts/films.mjs";

// The blog's Atom feed, named in every docs page's head once there's a post (the marketing pages add it themselves).
const posts = await loadPosts();
const feedLink = posts.length
  ? [{ tag: "link", attrs: { rel: "alternate", type: "application/atom+xml", title: "Fleetlayer blog", href: feedPath } }]
  : [];

// Sidebar groups in the order site.config.mjs lists them. Advanced starts collapsed.
const groups = [];
for (const p of pages) {
  let g = groups.find((x) => x.label === p.group);
  if (!g) groups.push((g = { label: p.group, items: [], collapsed: p.group === "Advanced" }));
  g.items.push(`${docsBase}/${p.file}`);
}

export default defineConfig({
  site: site.url,
  trailingSlash: "always",
  // A blog post's relative images and links point at its folder, /blog/<slug>/ (scripts/blog.mjs).
  markdown: { processor: satteri({ mdastPlugins: [blogFilesPlugin] }) },
  integrations: [
    // Starlight adds this itself when it's missing; listed here so private pages stay out of the sitemap.
    sitemap({ filter: (page) => !privatePages.some((p) => page === site.url + p) }),
    starlight({
      title: site.title,
      description: site.summary,
      logo: { src: "./src/assets/mark.svg", replacesTitle: false },
      favicon: "/favicon.svg",
      // The PNG favicons and the apple-touch-icon (the homepage lists the same), then privacy-friendly analytics by
      // Plausible (no cookies), which the homepage adds in src/pages/index.astro too.
      head: [
        { tag: "link", attrs: { rel: "icon", href: "/favicon-32.png", type: "image/png", sizes: "32x32" } },
        { tag: "link", attrs: { rel: "icon", href: "/favicon-16.png", type: "image/png", sizes: "16x16" } },
        { tag: "link", attrs: { rel: "apple-touch-icon", href: "/apple-touch-icon.png" } },
        // The link-preview banner (site/public/og.png), as on the marketing pages.
        { tag: "meta", attrs: { property: "og:image", content: "https://fleetlayer.ai/og.png" } },
        { tag: "meta", attrs: { property: "og:image:width", content: "1200" } },
        { tag: "meta", attrs: { property: "og:image:height", content: "630" } },
        { tag: "meta", attrs: { name: "twitter:card", content: "summary_large_image" } },
        { tag: "meta", attrs: { name: "twitter:image", content: "https://fleetlayer.ai/og.png" } },
        { tag: "script", attrs: { async: true, src: "https://pa.docspring.com/js/pa-uqEecMZ-VpxrX9c2zdVKv.js" } },
        ...feedLink,
        // Tabs in a doc (scripts/tabs.mjs) work without this through #links and CSS. It keeps the reader's last
        // choice (an address naming a tab wins, and is kept) and switches without jumping down the page.
        {
          tag: "script",
          content: `document.addEventListener("DOMContentLoaded",()=>{for(const box of document.querySelectorAll(".fl-tabs")){const tabs=[...box.querySelectorAll(":scope>.fl-tab")];const ids=tabs.map((t)=>t.id);const key="fleetlayer-tab:"+location.pathname;const show=(id,keep)=>{if(!ids.includes(id))return;box.dataset.active=id;for(const t of tabs){t.classList.toggle("is-active",t.id===id);}if(keep){try{localStorage.setItem(key,id)}catch{}}};let saved=null;try{saved=localStorage.getItem(key)}catch{}const target=location.hash.slice(1);if(ids.includes(target))show(target,true);else if(saved)show(saved,false);box.addEventListener("click",(e)=>{const a=e.target.closest(".fl-tab-bar a");if(!a)return;e.preventDefault();const id=a.getAttribute("href").slice(1);show(id,true);history.replaceState(null,"","#"+id);});addEventListener("hashchange",()=>show(location.hash.slice(1),true));}});`,
        },
        // A doc's films (scripts/films.mjs): YouTube's player replaces the poster only once someone presses play.
        { tag: "script", content: FILM_SCRIPT },
        {
          tag: "script",
          content:
            "window.plausible=window.plausible||function(){(plausible.q=plausible.q||[]).push(arguments)},plausible.init=plausible.init||function(i){plausible.o=i||{}};plausible.init()",
        },
      ],
      social: [{ icon: "github", label: "GitHub", href: repo }],
      sidebar: groups,
      customCss: ["./src/styles/docs.css", "./src/styles/film.css"],
      lastUpdated: false,
      pagination: true,
      // Plain code frames: no drawn terminal window around shell blocks.
      expressiveCode: { defaultProps: { frame: "code" } },
      components: {
        PageTitle: "./src/components/PageTitle.astro",
        Footer: "./src/components/Footer.astro",
      },
    }),
  ],
});
