#!/usr/bin/env node
"use strict";

// Starts the tenawa program that npm installed for this computer and steps
// out of the way: same arguments, same standard input and output, same exit
// code. The program itself comes from one of the per-platform packages listed
// under optionalDependencies; npm installs only the one that fits.

const { spawn } = require("node:child_process");
const { locateProgram } = require("../lib/platforms.js");

const found = locateProgram(process.platform, process.arch, require.resolve);
if (!found.path) {
  process.stderr.write(`${found.message}\n`);
  process.exit(1);
}

const child = spawn(found.path, process.argv.slice(2), { stdio: "inherit" });

// A signal sent to this launcher is meant for the program. Windows has no
// signals to hand on: Ctrl+C, Ctrl+Break and a closing console window reach
// every program of the console, the program included, and `child.kill` there
// ends the program outright. So on Windows the launcher only listens, which
// keeps it waiting for the program's own exit.
const onWindows = process.platform === "win32";
const forwarded = onWindows ? ["SIGINT", "SIGBREAK", "SIGHUP"] : ["SIGINT", "SIGTERM", "SIGHUP"];
for (const signal of forwarded) {
  process.on(signal, () => {
    if (onWindows) {
      return;
    }
    try {
      child.kill(signal);
    } catch {
      // The program has already ended; its exit is reported below.
    }
  });
}

child.on("error", (error) => {
  process.stderr.write(`tenawa could not be started (${found.path}): ${error.message}\n`);
  process.exit(1);
});

child.on("exit", (code, signal) => {
  if (signal) {
    // End the way the program ended, so the caller sees the same thing.
    for (const name of forwarded) {
      process.removeAllListeners(name);
    }
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
