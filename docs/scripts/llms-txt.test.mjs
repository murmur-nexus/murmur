/**
 * docs/llms.txt is copied to the site root unchanged, so anything in it
 * reaches agents that read the published file.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const llms = readFileSync(fileURLToPath(new URL("../llms.txt", import.meta.url)), "utf8");

test("llms.txt: carries no HTML comment", () => {
  assert.ok(
    !llms.includes("<!--"),
    "docs/llms.txt is published as is and must carry no HTML comment (found `<!--`)"
  );
});
