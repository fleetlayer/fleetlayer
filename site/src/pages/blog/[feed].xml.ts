// /blog/feed.xml: the posts as an Atom feed, with each post's full HTML. Built only when there's a post.
import type { APIRoute } from "astro";
import { getCollection } from "astro:content";
import { loadPosts, atomFeed } from "../../../scripts/blog.mjs";

export async function getStaticPaths() {
  const posts = await loadPosts();
  return posts.length ? [{ params: { feed: "feed" }, props: { posts } }] : [];
}

export const GET: APIRoute = async ({ props }) => {
  const html = new Map((await getCollection("blog")).map((e) => [e.id, e.rendered?.html ?? ""]));
  return new Response(atomFeed(props.posts, html), { headers: { "Content-Type": "application/atom+xml; charset=utf-8" } });
};
