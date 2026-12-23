/**
 * docs/llms.txt is copied to the site root unchanged, so anything in it
 * reaches agents that read the published file.
 */

import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const llms = readFileSync(fileURLToPath(new URL("../llms.txt", import.meta.url)), "utf8");

test("llms.txt: carries no HTML comment", () => {
  assert.ok(
    !llms.includes("<!--"),
    "docs/llms.txt is published as is and must carry no HTML comment (found `<!--`)"
  );
});

test("llms.txt: every link resolves", () => {
  const content = fileURLToPath(new URL("../content/", import.meta.url));
  const links = [...llms.matchAll(/\]\((\/[^)\s]*\.md)\)/g)].map((m) => m[1]);
  const dead = links.filter((link) => {
    const page = link.slice(1, -".md".length);
    return !existsSync(`${content}${page}.md`) && !existsSync(`${content}${page}/index.md`);
  });
  assert.ok(links.length > 0, "docs/llms.txt has no `](/...md)` links to check");
  assert.deepEqual(
    dead,
    [],
    `docs/llms.txt links to pages that do not exist:\n${dead.join("\n")}`
  );
});
