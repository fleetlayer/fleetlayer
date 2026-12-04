// /blog.md: the blog's index as Markdown for agents. Built only when there's a post.
import type { APIRoute } from "astro";
import { loadPosts, indexMarkdown } from "../../scripts/blog.mjs";

export async function getStaticPaths() {
  const posts = await loadPosts();
  return posts.length ? [{ params: { blog: "blog" }, props: { posts } }] : [];
}

export const GET: APIRoute = ({ props }) =>
  new Response(indexMarkdown(props.posts), { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
