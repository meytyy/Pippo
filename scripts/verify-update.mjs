#!/usr/bin/env node
// Verifies a published release the way the in-app updater does:
//   latest.json → every platform URL downloads → its minisign signature matches the
//   public key in src-tauri/tauri.conf.json.
//
//   node scripts/verify-update.mjs                       # latest release
//   node scripts/verify-update.mjs https://…/latest.json # any latest.json
import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";

const conf = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const url = process.argv[2] ?? conf.plugins.updater.endpoints[0];

// minisign public key: "untrusted comment: …\n" + base64("Ed" + keyId(8) + key(32))
const pubText = Buffer.from(conf.plugins.updater.pubkey, "base64").toString("utf8");
const pub = Buffer.from(pubText.trim().split("\n").pop(), "base64");
const keyId = pub.subarray(2, 10);
const key = createPublicKey({
  key: { kty: "OKP", crv: "Ed25519", x: pub.subarray(10, 42).toString("base64url") },
  format: "jwk",
});

async function get(u) {
  const r = await fetch(u, { redirect: "follow" });
  if (!r.ok) throw new Error(`${r.status} ${u}`);
  return Buffer.from(await r.arrayBuffer());
}

const manifest = JSON.parse((await get(url)).toString("utf8"));
console.log(`latest.json: version ${manifest.version}, ${Object.keys(manifest.platforms).join(", ")}`);
let ok = true;
const cache = new Map();
for (const [platform, { url: fileUrl, signature }] of Object.entries(manifest.platforms)) {
  // signature = base64(minisign .sig file): comment, base64(alg(2)+keyId(8)+sig(64)), trusted comment, global sig
  const lines = Buffer.from(signature, "base64").toString("utf8").trim().split("\n");
  const sigBlob = Buffer.from(lines[1], "base64");
  const alg = sigBlob.subarray(0, 2).toString("latin1");
  const sig = sigBlob.subarray(10, 74);
  const sameKey = sigBlob.subarray(2, 10).equals(keyId);
  if (!cache.has(fileUrl)) cache.set(fileUrl, await get(fileUrl));
  const file = cache.get(fileUrl);
  // "ED" = signature over BLAKE2b-512(file) (prehashed), "Ed" = over the file itself
  const msg = alg === "ED" ? createHash("blake2b512").update(file).digest() : file;
  const good = sameKey && verify(null, msg, key, sig);
  // the trusted comment is signed too (global signature over sig + comment)
  const trusted = lines[2].replace(/^trusted comment: /, "");
  const globalOk = verify(null, Buffer.concat([sig, Buffer.from(trusted)]), key, Buffer.from(lines[3], "base64"));
  ok &&= good && globalOk;
  console.log(
    `${good && globalOk ? "OK  " : "FAIL"} ${platform.padEnd(15)} ${(file.length / 1048576).toFixed(1)} MB  ${fileUrl}` +
      (sameKey ? "" : "  (signed with a different key!)"),
  );
}
process.exit(ok ? 0 : 1);
