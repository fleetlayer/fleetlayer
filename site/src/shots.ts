// The homepage's screenshots, at the URLs VisualCI's gallery manifest gives them (`?v=` per approved version), read once
// per build. The pure parts, and why, are in gallery.ts (`shotUrl`).
import { MANIFEST, shotUrl, shotUrls } from "./gallery";

const urls: Map<string, string> | null = await fetch(MANIFEST)
  .then(async (res) => (res.ok ? shotUrls(await res.json()) : null))
  .catch(() => null);
if (!urls) console.warn(`VisualCI's gallery manifest (${MANIFEST}) didn't answer: the homepage links its screenshots' bare URLs`);

/** A published shot's URL (`overview-light-1440`); the build fails on one the gallery doesn't publish. */
export function visualci(shot: string): string {
  return shotUrl(urls, shot);
}
