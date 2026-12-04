// /blog/<slug>.md: a post as Markdown for agents, with absolute links.
import type { APIRoute } from "astro";
import { loadPosts, markdownCopy } from "../../../scripts/blog.mjs";

export async function getStaticPaths() {
  return (await loadPosts()).map((post) => ({ params: { slug: post.slug }, props: { post } }));
}

export const GET: APIRoute = ({ props }) =>
  new Response(markdownCopy(props.post), { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
