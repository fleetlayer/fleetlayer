// The explainer films, hosted on YouTube and shown on the site as a "lite" embed: our own poster and a play button,
// a link to YouTube that works without JavaScript, and the youtube-nocookie.com player only once someone presses play
// (nothing from YouTube loads before that). The homepage uses it through components/Film.astro, and a doc through a
// line of its own, `<!-- film: everyday -->` (filmsForSite below). Their source is the fleetlayer-videos repo.
//
// Each film's YouTube ID lives here and only here (the Fleetlayer channel, @fleetlayer). A film without one isn't
// shown, so a build can't publish a placeholder; FLEETLAYER_FILM_PREVIEW=1 shows it anyway (a dev server).

export const FILMS = {
  story: {
    id: "P8Ig1ji2oac",
    title: "You've been there",
    length: "1:21",
    poster: "/img/films/story",
  },
  everyday: {
    id: "_iNTC16Z87E",
    title: "What is Fleetlayer?",
    length: "1:52",
    poster: "/img/films/everyday",
  },
  technical: {
    id: "nNcEiSjJ9uw",
    title: "How Fleetlayer works",
    length: "2:46",
    poster: "/img/films/technical",
  },
};

const preview = () => typeof process !== "undefined" && process.env.FLEETLAYER_FILM_PREVIEW === "1";

const escape = (s) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;");

export const watchUrl = (id) => `https://www.youtube.com/watch?v=${id}`;

// The markup for one film, or "" when it has no YouTube ID yet. One line, so Markdown leaves it alone.
export function filmHtml(key) {
  const film = FILMS[key];
  if (!film) throw new Error(`no film called "${key}" (scripts/films.mjs)`);
  if (!film.id && !preview()) return "";
  const id = film.id ?? "";
  const label = escape(`Play the video: ${film.title} (${film.length})`);
  return (
    `<figure class="fl-film">` +
    `<a class="fl-film__play" href="${id ? watchUrl(id) : "#"}" data-film="${id}" data-title="${escape(film.title)}" aria-label="${label}">` +
    `<img src="${film.poster}.webp" srcset="${film.poster}-960.webp 960w, ${film.poster}.webp 1920w" ` +
    `sizes="(min-width: 1180px) 1120px, 100vw" width="1920" height="1080" alt="" loading="lazy" decoding="async">` +
    `<span class="fl-film__button" aria-hidden="true">` +
    `<svg viewBox="0 0 16 16" width="16" height="16"><path d="M4.5 2.8v10.4a.6.6 0 0 0 .9.5l8.2-5.2a.6.6 0 0 0 0-1L5.4 2.3a.6.6 0 0 0-.9.5Z"/></svg>` +
    `<span>Watch</span><span class="fl-film__length">${film.length}</span></span>` +
    `</a></figure>`
  );
}

// Swaps the poster for the player on a press, and sends focus into it. One listener for the whole page.
export const FILM_SCRIPT = `document.addEventListener("click",(e)=>{const a=e.target.closest&&e.target.closest("a[data-film]");if(!a||!a.dataset.film||e.metaKey||e.ctrlKey||e.shiftKey)return;e.preventDefault();const f=document.createElement("iframe");f.src="https://www.youtube-nocookie.com/embed/"+a.dataset.film+"?autoplay=1&rel=0&modestbranding=1&playsinline=1";f.title=a.dataset.title;f.allow="autoplay; encrypted-media; picture-in-picture; fullscreen";f.allowFullscreen=true;f.className="fl-film__player";a.replaceWith(f);f.focus();});`;

const LINE = /^<!-- film: ([a-z]+) -->$/gm;

// A doc's `<!-- film: key -->` lines become the film on the site.
export const filmsForSite = (body) => body.replace(LINE, (_, key) => filmHtml(key));

// In the Markdown copies (llms.txt) a film is a link to it, or nothing until it has an ID.
export const filmsForMarkdown = (body) =>
  body.replace(LINE, (_, key) => {
    const film = FILMS[key];
    if (!film) throw new Error(`no film called "${key}" (scripts/films.mjs)`);
    return film.id ? `Watch the video: [${film.title} (${film.length})](${watchUrl(film.id)})` : "";
  });
