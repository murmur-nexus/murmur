/**
 * Checks the built portal. MkDocs cannot check links from it into the project
 * sites, because they are separate builds.
 *
 * Run after `scripts/assemble-root.mjs`.
 */

import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const MURMUR = fileURLToPath(new URL("../site", import.meta.url));
const ROOT = fileURLToPath(new URL("../home/site", import.meta.url));

const read = (name) => readFileSync(path.join(ROOT, name), "utf8");

test("every portal link into the Murmur docs names a built page", () => {
  const links = [...read("index.html").matchAll(/href="(murmur\/[^"#?]*)"/g)].map((m) => m[1]);
  assert.ok(links.length > 1, "the portal links to no Murmur page");
  for (const link of links) {
    const page = path.join(MURMUR, link.slice("murmur/".length), "index.html");
    assert.ok(existsSync(page), `${link} is not a page of the Murmur docs`);
  }
});

test("the portal links to the Nexus docs", () => {
  assert.match(read("index.html"), /href="nexus\/"/);
});

test("the discovery files are at the domain root", () => {
  for (const name of [
    ".well-known/api-catalog",
    ".well-known/ai-catalog.json",
    ".well-known/agent-skills/index.json",
    "404.html",
    "index.md",
    "llms.txt",
    "robots.txt",
    "search-content.json",
    "search-index.json",
  ]) {
    assert.ok(existsSync(path.join(ROOT, name)), `${name} is missing from the root`);
  }
});

test("llms.txt at the root links into both project sites", () => {
  const llms = read("llms.txt");
  assert.match(llms, /\]\(\/murmur\/getting-started\/quickstart\.md\)/);
  assert.match(llms, /\]\(\/nexus\/llms\.txt\)/);
});
