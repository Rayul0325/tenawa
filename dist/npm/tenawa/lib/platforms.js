"use strict";

// The builds tenawa ships and the npm package that carries each one.
// `dist/npm/assemble.js` makes the packages from this table and the launcher
// picks from it, so the two cannot disagree. Keep the targets in step with
// dist/pack.sh (a test compares them).
const PLATFORMS = [
  { target: "aarch64-apple-darwin", os: "darwin", cpu: "arm64", package: "tenawa-darwin-arm64" },
  { target: "x86_64-apple-darwin", os: "darwin", cpu: "x64", package: "tenawa-darwin-x64" },
  { target: "aarch64-unknown-linux-musl", os: "linux", cpu: "arm64", package: "tenawa-linux-arm64" },
  { target: "x86_64-unknown-linux-musl", os: "linux", cpu: "x64", package: "tenawa-linux-x64" },
  { target: "x86_64-pc-windows-msvc", os: "win32", cpu: "x64", package: "tenawa-win32-x64" },
];

// Where the program sits inside its package. Windows starts a program by the
// ending of its file name; the others have none.
function programPath(row) {
  return row.os === "win32" ? "bin/tenawa.exe" : "bin/tenawa";
}

// The row for a computer, given Node's `process.platform` and `process.arch`,
// or undefined when tenawa has no build for it.
function platformFor(platform, arch) {
  return PLATFORMS.find((row) => row.os === platform && row.cpu === arch);
}

// What to tell a person whose computer has no build.
function unsupportedMessage(platform, arch) {
  const supported = PLATFORMS.map((row) => `${row.os} ${row.cpu}`).join(", ");
  const none = `tenawa has no build for this computer (${platform} ${arch}). It supports: ${supported}.`;
  if (platform === "win32") {
    return `${none} The build for Windows is for x64 only. Inside WSL, npm installs the Linux build, and that is the one that runs.`;
  }
  return none;
}

// What to tell a person whose computer has a build that is not installed.
function missingMessage(row) {
  if (row.os === "win32") {
    // Two ways lead here and the launcher cannot tell them apart. It has no
    // program now, so the words give no `tenawa` command to run.
    return (
      `tenawa is installed without its program for this computer: the package ${row.package} is missing. ` +
      "It is an optional dependency, so npm leaves it out when optional dependencies are turned off " +
      "(--omit=optional, --no-optional), and can also leave it out without an error when the registry " +
      "does not give it. Install again with optional dependencies turned on: npm install -g tenawa"
    );
  }
  return (
    `tenawa is installed without its program for this computer: the package ${row.package} is missing. ` +
    "It is an optional dependency, so it is skipped when optional dependencies are turned off " +
    "(--omit=optional, --no-optional). Install tenawa again with them turned on: npm install -g tenawa"
  );
}

// Finds the program for a computer. `resolve` is `require.resolve` of the
// launcher. Returns { path } or { message }.
function locateProgram(platform, arch, resolve) {
  const row = platformFor(platform, arch);
  if (!row) {
    return { message: unsupportedMessage(platform, arch) };
  }
  try {
    return { path: resolve(`${row.package}/${programPath(row)}`) };
  } catch {
    return { message: missingMessage(row) };
  }
}

module.exports = { PLATFORMS, programPath, platformFor, unsupportedMessage, missingMessage, locateProgram };
