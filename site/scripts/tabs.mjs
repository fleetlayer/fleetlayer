// Tabs in a doc: a block between `<!-- tabs -->` and `<!-- /tabs -->` whose `## Heading` lines each start a tab.
// On GitHub and in the Markdown copies (llms.txt) the block is ordinary Markdown, every version in full one after the
// other. On the site each version is a <section> with a bar of plain links (#standard, #technical) at its top: CSS
// shows the first unless another is the URL's target, so the tabs work with JavaScript off, and the script in
// astro.config.mjs remembers the last choice (docs.css, `.fl-tabs`).

const OPEN = /^<!-- tabs -->$/m;
const BLOCK = /^<!-- tabs -->\n([\s\S]*?)^<!-- \/tabs -->$/gm;

const idOf = (name) =>
  name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");

export const hasTabs = (body) => OPEN.test(body);

// The tabs of one block: [{name, id, body}], from its `## ` headings. Text before the first heading isn't allowed,
// since it would belong to no tab.
function split(block, file) {
  const parts = block.split(/^## (.+)$/m);
  if (parts[0].trim() !== "") throw new Error(`${file}: a tabs block must start with a "## " heading`);
  const tabs = [];
  for (let i = 1; i < parts.length; i += 2) {
    const name = parts[i].trim();
    tabs.push({ name, id: idOf(name), body: parts[i + 1].trim() });
  }
  if (tabs.length < 2) throw new Error(`${file}: a tabs block needs at least two "## " headings`);
  if (new Set(tabs.map((t) => t.id)).size !== tabs.length) throw new Error(`${file}: two tabs have the same name`);
  return tabs;
}

// The site's version. Inside a tab its `### ` headings move up a level, since the tab's own heading is the bar.
// Blank lines around the Markdown keep it Markdown inside the HTML.
export function tabsForSite(body, file) {
  return body.replace(BLOCK, (_, block) => {
    const tabs = split(block, file);
    const sections = tabs.map((t) => {
      const links = tabs
        .map((o) => `<a href="#${o.id}"${o.id === t.id ? ' aria-current="true"' : ""}>${o.name}</a>`)
        .join("");
      const inner = t.body.replace(/^###(?=#* )/gm, "##");
      return `<section class="fl-tab" id="${t.id}" data-tab="${t.id}" aria-label="${t.name}">\n<nav class="fl-tab-bar" aria-label="Versions of this page">${links}</nav>\n\n${inner}\n\n</section>`;
    });
    return `<div class="fl-tabs">\n\n${sections.join("\n\n")}\n\n</div>`;
  });
}

// The Markdown copy's version: the markers go, the headings stay.
export function tabsForMarkdown(body, file) {
  return body.replace(BLOCK, (_, block) => {
    split(block, file);
    return block.trim();
  });
}
