import { test } from "node:test";
import assert from "node:assert/strict";
import { files } from "./link-files.mjs";

test("no IDs, no files", () => {
  assert.deepEqual(files({}), {});
  assert.deepEqual(files({ APPLE_TEAM_ID: "not a team", ANDROID_CERT_SHA256: "zz" }), {});
});

test("the team ID makes the Apple file for /connect", () => {
  const aasa = files({ APPLE_TEAM_ID: "ABCDE12345" })["apple-app-site-association"];
  assert.deepEqual(aasa.applinks.details[0].appIDs, ["ABCDE12345.ai.fleetlayer.app"]);
  assert.deepEqual(aasa.applinks.details[0].components, [{ "/": "/connect" }, { "/": "/connect/" }]);
});

test("the certificate makes the Android file", () => {
  const cert = Array(32).fill("ab").join(":");
  const links = files({ ANDROID_CERT_SHA256: cert })["assetlinks.json"];
  assert.equal(links[0].target.package_name, "ai.fleetlayer.app");
  assert.deepEqual(links[0].target.sha256_cert_fingerprints, [cert.toUpperCase()]);
});
