import { test } from "node:test";
import assert from "node:assert/strict";
import { badgeLabel, badgedTitle } from "./tab-badge.js";

test("the label caps at 99+", () => {
  assert.equal(badgeLabel(1), "1");
  assert.equal(badgeLabel(99), "99");
  assert.equal(badgeLabel(100), "99+");
});

test("the title carries the count, and nothing at zero", () => {
  assert.equal(badgedTitle("Questions · Fleetlayer", 3), "(3) Questions · Fleetlayer");
  assert.equal(badgedTitle("Quietdeck", 120), "(99+) Quietdeck");
  assert.equal(badgedTitle("Quietdeck", 0), "Quietdeck");
});
