import { defineCollection } from "astro:content";
import { glob } from "astro/loaders";
import { z } from "astro/zod";
import { docsLoader } from "@astrojs/starlight/loaders";
import { docsSchema } from "@astrojs/starlight/schema";

// src/content/docs/ is generated from the repo's docs/ by scripts/sync-docs.mjs.
// src/content/blog/<slug>.md are the blog's posts. scripts/blog.mjs holds their rules (required fields, drafts, no
// [TODO] in a published post) and decides which ship; the collection renders them.
export const collections = {
  docs: defineCollection({ loader: docsLoader(), schema: docsSchema() }),
  blog: defineCollection({
    loader: glob({ pattern: "*.md", base: "./src/content/blog" }),
    schema: z.object({
      title: z.string(),
      description: z.string(),
      date: z.coerce.date(),
      author: z.string(),
      image: z.string().optional(),
      draft: z.boolean().optional(),
    }),
  }),
};
