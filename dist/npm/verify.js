#!/usr/bin/env node
"use strict";

// Nothing has been decided yet, and that is no. It becomes 0 only where every
// package has been found right (or, with --assembled, every file). A run that ends any other way,
// one that just runs out of things to wait for too, is not a yes.
process.exitCode = 1;

// Says whether the launcher may be published: every per-platform package it
// names has to be on the registry, be the file built here, and read as
// `latest`.
//
//   node dist/npm/verify.js --version <version> --tarballs <folder>
//                           [--registry <url>] [--seconds <n>] [--userconfig <file>]
//   node dist/npm/verify.js --version <version> --tarballs <folder>
//                           --assembled <folder of dist/npm/assemble.js>
//
// <folder> holds what `npm pack` wrote, one `<name>-<version>.tgz` for the
// launcher and for each platform package: the files that are published. This
// script asks npm nothing, so nothing npm prints or keeps can answer for the
// registry: it reads the registry's record itself, over one connection per
// package, and only a 200 with the JSON of that package counts. It needs no
// account and publishes nothing.
//
// Exit codes: 0 publish the launcher, and the last line printed is then "The
// launcher may be published." (a caller asks for both). 2 not yet (a package
// is not there, or does not read as `latest`, or the registry gave no answer):
// look again later. 1 anything else: do not publish. A certificate that does
// not hold is 1: waiting does not mend it.
//
// With --assembled it asks the registry nothing and only looks at the files:
// each one has to hold, byte for byte, the package folder assembled in this
// run, so that a file left over from an earlier one is not published. (The
// programs in those folders are the ones assemble.js took from the archives it
// had checked against SHA256SUMS.) Exit code 0 or 1, and never the sentence
// above. To be run before the first publish.
//
// It does not go through a proxy. When one is set, in the environment or in
// the npm configuration file given with --userconfig, it says so.
//
// Why at all: a name that is still free on the registry can be taken by
// somebody else before the release, and a launcher that names a package which
// is not there leaves that computer without its program.

const { createHash } = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const https = require("node:https");
const path = require("node:path");
const zlib = require("node:zlib");

const TABLE = path.join(__dirname, "tenawa", "lib", "platforms.js");
// How many builds dist/ makes a package of (dist/pack.sh).
const BUILDS = 5;
const REGISTRY = "https://registry.npmjs.org";
// How long one look at the registry may take.
const SECONDS = 30;

const USAGE =
  "usage: node dist/npm/verify.js --version <version> --tarballs <folder> " +
  "[--registry <url>] [--seconds <n>] [--userconfig <file>] [--assembled <folder>]";
const YES = "The launcher may be published.";

// `code` is the exit code: 1, or 2 for "not yet".
class Refusal extends Error {
  constructor(message, code = 1) {
    super(message);
    this.code = code;
  }
}

function options(words) {
  const given = {};
  for (let at = 0; at < words.length; at += 2) {
    const name = words[at];
    const value = words[at + 1];
    const known = ["--version", "--tarballs", "--registry", "--seconds", "--userconfig", "--assembled"];
    if (!known.includes(name) || value === undefined) {
      throw new Refusal(USAGE);
    }
    given[name.slice(2)] = value;
  }
  for (const name of ["version", "tarballs"]) {
    if (!given[name]) {
      throw new Refusal(`--${name} is required. ${USAGE}`);
    }
  }
  return given;
}

// The registry's address without a closing slash. Plain http is for a registry
// on this computer alone (a rehearsal).
function registryAt(given = REGISTRY) {
  let url;
  try {
    url = new URL(given);
  } catch {
    throw new Refusal(`${given} is not an address.`);
  }
  const here = ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname);
  if (url.protocol !== "https:" && !(url.protocol === "http:" && here)) {
    throw new Refusal(`the registry is read over https (http only on this computer), not from ${given}.`);
  }
  return url.href.replace(/\/+$/, "");
}

// Where a proxy is set: the variables and the lines of npm's configuration
// file that npm would go through. Names only: the address may hold a password.
function proxies(userconfig) {
  const variables = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];
  variables.push("npm_config_https_proxy", "npm_config_proxy");
  const found = variables.filter((name) => process.env[name]);
  let written = "";
  try {
    written = userconfig ? fs.readFileSync(userconfig, "utf8") : "";
  } catch {
    // A file that cannot be read sets nothing that can be named.
  }
  for (const [, key, value] of written.matchAll(/^[ \t]*(https-proxy|proxy)[ \t]*=[ \t]*(\S*)/gm)) {
    if (value !== "" && value !== "null") {
      found.push(`${key} in ${userconfig}`);
    }
  }
  return found;
}

// The file `npm publish` is given, and its bytes.
function tarball(folder, name, version) {
  const file = path.resolve(folder, `${name}-${version}.tgz`);
  if (!fs.existsSync(file)) {
    throw new Refusal(`there is no ${file}. Run \`npm pack\` for every package first.`);
  }
  return fs.readFileSync(file);
}

// The files inside a package's tarball, by their names there.
function filesOf(bytes) {
  const tar = zlib.gunzipSync(bytes);
  const files = new Map();
  const text = (from, to) => tar.toString("utf8", from, to).split("\0")[0];
  for (let at = 0; at + 512 <= tar.length && tar[at] !== 0; ) {
    const size = parseInt(text(at + 124, at + 136).trim() || "0", 8);
    files.set(text(at, at + 100), tar.subarray(at + 512, at + 512 + size));
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

// The names of the platform packages, when the launcher's file agrees with the
// table of this checkout.
function platformPackages(folder, version) {
  const { PLATFORMS } = require(TABLE);
  const names = PLATFORMS.map((row) => row.package);
  if (names.length === 0) {
    throw new Refusal(`${TABLE} names no platform package, so there is nothing to compare.`);
  }
  if (new Set(names).size < BUILDS) {
    throw new Refusal(`${TABLE} names ${new Set(names).size} platform packages, and dist/ builds ${BUILDS}.`);
  }
  const files = filesOf(tarball(folder, "tenawa", version));
  const manifest = JSON.parse(String(files.get("package/package.json") || "{}"));
  if (manifest.name !== "tenawa" || manifest.version !== version) {
    throw new Refusal(`the launcher's file holds ${manifest.name} ${manifest.version}, not tenawa ${version}.`);
  }
  // The table the launcher carries is what it looks in on a computer.
  const carried = files.get("package/lib/platforms.js");
  if (!carried || !carried.equals(fs.readFileSync(TABLE))) {
    throw new Refusal(`the launcher's file does not carry the platforms.js of this checkout.`);
  }
  const named = manifest.optionalDependencies || {};
  for (const name of names) {
    if (named[name] !== version) {
      throw new Refusal(
        `the launcher does not name ${name}@${version} in its optionalDependencies, ` +
          "so a computer of that kind would be left without its program.",
      );
    }
  }
  for (const name of Object.keys(named)) {
    if (!names.includes(name)) {
      throw new Refusal(`the launcher names ${name}, which platforms.js does not.`);
    }
  }
  return names;
}

// One GET: { status, body }, { untrusted: why } when the certificate does not
// hold, or { failed: why } when no whole answer came. It settles whatever the
// other end does, and by the time limit at the latest.
function get(url, seconds) {
  return new Promise((resolve) => {
    let request;
    let socket;
    let answered = false;
    const settle = (answer) => {
      clearTimeout(limit);
      resolve(answer);
      if (request) {
        request.destroy();
      }
    };
    const limit = setTimeout(() => settle({ failed: `no answer within ${seconds} s` }), seconds * 1000);
    const failed = (error) => {
      // Set by Node when it is the certificate that was refused.
      const untrusted = socket && socket.authorizationError;
      settle(untrusted ? { untrusted: error.message } : { failed: error.message });
    };
    const transport = url.startsWith("https:") ? https : http;
    const headers = { accept: "application/json", "cache-control": "no-cache" };
    // (Said here so that no variable of the environment turns it off.)
    const how = { agent: false, headers, rejectUnauthorized: true };
    request = transport.get(url, how, (response) => {
      answered = true;
      const parts = [];
      response.on("data", (part) => parts.push(part));
      response.on("error", failed);
      response.on("end", () =>
        settle({ status: response.statusCode, body: Buffer.concat(parts).toString("utf8") }),
      );
      response.on("close", () => settle({ failed: "the answer was cut off" }));
    });
    request.on("socket", (given) => {
      socket = given;
    });
    request.on("error", failed);
    // A switch to another protocol is not an answer.
    request.on("upgrade", (response, connection) => {
      connection.destroy();
      settle({ failed: `status ${response.statusCode}` });
    });
    request.on("close", () => {
      if (!answered) {
        settle({ failed: "the connection closed without an answer" });
      }
    });
  });
}

// What the registry holds of `name`: { record }, { absent: true }, or
// { unknown: why } when it gave no answer.
async function onTheRegistry(registry, name, seconds) {
  const answer = await get(`${registry}/${name}`, seconds);
  if (answer.untrusted !== undefined) {
    return { untrusted: answer.untrusted };
  }
  if (answer.failed !== undefined) {
    return { unknown: answer.failed };
  }
  if (answer.status === 404) {
    return { absent: true };
  }
  if (answer.status !== 200) {
    return { unknown: `status ${answer.status}` };
  }
  let record;
  try {
    record = JSON.parse(answer.body);
  } catch {
    return { unknown: "an answer that is not JSON" };
  }
  if (!record || record.name !== name) {
    return { unknown: "an answer that is not the record of this package" };
  }
  return { record };
}

// The files of a folder, as paths with `/` from its top. (`npm pack` never
// takes a .DS_Store along. Walked here: Node 18 has not always had a readdir
// that goes into folders.)
function filesIn(folder, under = "") {
  return fs.readdirSync(path.join(folder, under), { withFileTypes: true }).flatMap((entry) => {
    const inside = under === "" ? entry.name : `${under}/${entry.name}`;
    if (entry.isDirectory()) {
      return filesIn(folder, inside);
    }
    return entry.name === ".DS_Store" ? [] : [inside];
  });
}

// Refuses the first file of `name` that is not the folder assembled for it.
function sameAsAssembled(tarballs, assembled, name, version) {
  const folder = path.resolve(assembled, name);
  const packed = filesOf(tarball(tarballs, name, version));
  if (!fs.existsSync(folder)) {
    throw new Refusal(`there is no ${folder}. Assemble the packages first.`);
  }
  const names = new Set(filesIn(folder).map((inside) => `package/${inside}`));
  packed.forEach((bytes, entry) => names.add(entry));
  for (const entry of names) {
    const there = path.join(folder, entry.slice("package/".length));
    const held = packed.get(entry);
    if (!held || !fs.existsSync(there) || !held.equals(fs.readFileSync(there))) {
      throw new Refusal(
        `${name}-${version}.tgz does not hold what ${folder} holds (${entry.slice("package/".length)}): ` +
          "it was packed from another assembly. If nothing of this version is on the registry yet, " +
          `delete ${path.resolve(tarballs)} and run the publishing commands again.`,
      );
    }
  }
}

// Why the registry's `name` is not yet, or never will be, the file built here;
// undefined when it is.
function against(there, name, version, built) {
  const spec = `${name}@${version}`;
  if (there.untrusted !== undefined) {
    return new Refusal(`the certificate of the registry was refused for ${spec} (${there.untrusted}).`);
  }
  if (there.unknown !== undefined) {
    return new Refusal(`the registry gave no answer for ${spec} (${there.unknown}). Nothing is known about it.`, 2);
  }
  const entry = there.record && there.record.versions && there.record.versions[version];
  if (!entry) {
    return new Refusal(`${spec} is not on the registry.`, 2);
  }
  if (entry.name !== name || entry.version !== version) {
    return new Refusal(`the registry's record under ${spec} is of ${entry.name} ${entry.version}.`);
  }
  const integrity = entry.dist && entry.dist.integrity;
  if (integrity !== built) {
    return new Refusal(
      `${spec} on the registry is not the package built here (on the registry: ${integrity}; ` +
        `built here: ${built}). Somebody else may hold the name.`,
    );
  }
  const latest = there.record["dist-tags"] && there.record["dist-tags"].latest;
  if (latest !== version) {
    return new Refusal(`\`latest\` of ${name} reads ${latest}, not ${version}.`, 2);
  }
  return undefined;
}

async function verify(words) {
  const given = options(words);
  const { version, tarballs } = given;
  const registry = registryAt(given.registry);
  const seconds = Number(given.seconds || SECONDS);
  if (!(seconds > 0)) {
    throw new Refusal(`--seconds takes a number above 0, not ${given.seconds}.`);
  }
  const proxy = proxies(given.userconfig);
  if (proxy.length > 0) {
    process.stderr.write(
      `verify: a proxy is set (${proxy.join(", ")}); this look does not go through it, ` +
        "it reads the registry directly.\n",
    );
  }
  const names = platformPackages(tarballs, version);
  if (given.assembled !== undefined) {
    for (const name of [...names, "tenawa"]) {
      sameAsAssembled(tarballs, given.assembled, name, version);
    }
    process.stdout.write(`The ${names.length + 1} files hold the packages assembled in ${given.assembled}.\n`);
    process.exitCode = 0;
    return;
  }
  const built = names.map(
    (name) => `sha512-${createHash("sha512").update(tarball(tarballs, name, version)).digest("base64")}`,
  );
  const there = await Promise.all(names.map((name) => onTheRegistry(registry, name, seconds)));
  const refused = names.map((name, at) => against(there[at], name, version, built[at])).filter(Boolean);
  if (refused.length > 0) {
    throw new Refusal(
      `${refused.map((refusal) => refusal.message).join("\nverify: ")}\nverify: Do not publish the launcher.`,
      // One that will never be right decides.
      Math.min(...refused.map((refusal) => refusal.code)),
    );
  }
  process.stdout.write(`The ${names.length} platform packages on the registry are the files built here.\n${YES}\n`);
  // The one place that says yes.
  process.exitCode = 0;
}

verify(process.argv.slice(2)).catch((error) => {
  if (!(error instanceof Refusal)) {
    throw error;
  }
  process.stderr.write(`verify: ${error.message}\n`);
  process.exitCode = error.code;
});
