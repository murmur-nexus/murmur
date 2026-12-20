#!/usr/bin/env node
/**
 * Complete the root of docs.murmur.nexus after both sites are built.
 *
 *     mkdocs build && node scripts/agent-artifacts.mjs
 *     mkdocs build -f home/mkdocs.yml && node scripts/assemble-root.mjs
 *
 * Clients look for the discovery files at the domain root: `mur help` prints
 * /llms.txt, the response headers link /llms.txt and the api-catalog, and the
 * ask-docs service reads the search index there. The Murmur build writes them
 * under site/, so this copies them beside the portal in home/site/.
 */

import { appendFile, cp, copyFile, rm } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DOCS_DIR = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const MURMUR = path.join(DOCS_DIR, "site");
const ROOT = path.join(DOCS_DIR, "home", "site");

export const ROOT_FILES = [
  ".well-known",
  "agent-readability.json",
  "llms-full.txt",
  "llms.txt",
  "robots.txt",
  "search-content.json",
  "search-index.json",
  "sitemap.md",
  "sitemap.xml",
];

const NEXUS_SECTION = `
## Nexus

- [Nexus documentation map](/nexus/llms.txt): A terminal for Murmur capsules, and Transit, the board that moves work through them.
`;

for (const name of ROOT_FILES) {
  await cp(path.join(MURMUR, name), path.join(ROOT, name), { recursive: true });
}

for (const name of ["llms.txt", path.join(".well-known", "llms.txt")]) {
  await appendFile(path.join(ROOT, name), NEXUS_SECTION);
}

await appendFile(path.join(ROOT, "robots.txt"), "\nSitemap: https://docs.murmur.nexus/nexus/sitemap.xml\n");

// The portal's own gzipped sitemap would contradict the sitemap.xml copied above.
await rm(path.join(ROOT, "sitemap.xml.gz"), { force: true });

// The markdown twin of "/" for an agent that asks for markdown there.
await copyFile(path.join(ROOT, "llms.txt"), path.join(ROOT, "index.md"));

console.log(`assemble-root: ${ROOT_FILES.length} discovery entries -> home/site/`);
