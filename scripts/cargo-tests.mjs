// Let Cargo choose the binaries, working directories, environment (including
// build-script settings), and libtest arguments. A Cargo target runner records
// each invocation instead of starting it. Only after heavy.sh exits do we run
// the saved commands. No second Cargo invocation or access to its build lock.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { stripVTControlCharacters } from "node:util";
import { createInterface } from "node:readline";

const scripts = import.meta.dirname;
const heavy = path.join(scripts, "heavy.sh");
const [mode, ...args] = process.argv.slice(2);
const env = process.env;

// By its real path: macOS names a running program without the /var shortcut,
// and a test that looks for its own program has to find the same name.
function temporaryFolder(prefix) {
  return fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), prefix));
}

function snapshot(source, destination) {
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  if (process.platform === "darwin") {
    // A link gives a running program two names, and macOS tells it whichever was
    // looked at last. A clone has one name and takes no space. Node can't make
    // one here: its copy flag writes every byte again, 50 GB for the app's tests.
    if (fs.existsSync(destination)) return;
    const copied = spawnSync("/bin/cp", ["-c", source, destination], { stdio: ["ignore", "ignore", "inherit"] });
    if (copied.status !== 0) throw copied.error ?? new Error(`couldn't clone ${source}`);
    return;
  }
  try {
    fs.linkSync(source, destination);
  } catch (error) {
    if (error.code === "EEXIST") return;
    fs.copyFileSync(source, destination, fs.constants.COPYFILE_FICLONE);
  }
}

// The executable can be in the shared build directory, which may be
// pruned immediately after Cargo exits. Keep its runtime search paths too.
// CARGO_BIN_EXE_* names exports in the checkout's own target directory.
function record([dir, runner, target, binary, ...argv]) {
  delete env[runner];
  delete env.KUVO_HEAVY_HELD;
  const exe = path.join(dir, path.basename(path.dirname(binary)), path.basename(binary));
  snapshot(binary, exe);
  const search = "DYLD_FALLBACK_LIBRARY_PATH";
  const roots = [env.CARGO_BUILD_BUILD_DIR, target].filter(Boolean);
  if (env[search]) {
    env[search] = env[search].split(":").map(folder => {
      if (!roots.some(root => folder.startsWith(root + "/")) || !fs.existsSync(folder)) return folder;
      const copy = path.join(dir, "libs", folder);
      for (const file of fs.readdirSync(folder)) {
        if (file.endsWith(".dylib") || file.endsWith(".so")) {
          snapshot(path.join(folder, file), path.join(copy, file));
        }
      }
      return copy;
    }).join(":");
  }
  // Keep the environment off disk and out of the normal build output.
  fs.writeFileSync(3, JSON.stringify({ exe, argv, cwd: process.cwd(), env }) + "\n");
}

function runTests() {
  const { tests, keepGoing, nextest } = JSON.parse(fs.readFileSync(3, "utf8"));
  const threads = testThreads();
  if (threads) env.RUST_TEST_THREADS ||= threads;
  if (nextest) {
    if (threads) env.NEXTEST_TEST_THREADS ||= threads;
    const result = spawnSync("cargo-nextest", ["nextest", "run", ...nextest], { stdio: "inherit" });
    if (result.error) console.error(result.error.message);
    return result.status ?? 1;
  }
  const failures = [];
  for (const { exe, argv, cwd, env: settings, heading } of tests) {
    if (heading) console.error(heading);
    const result = spawnSync(exe, argv, { cwd, env: { ...env, ...settings }, stdio: "inherit" });
    if (result.status === 0) continue;
    if (result.error) console.error(result.error.message);
    const target = rerun(settings, heading, exe);
    console.error(`error: test failed, to rerun pass \`${target}\``);
    if (result.signal) console.error(`  process stopped by ${result.signal}`);
    if (!keepGoing) return 101;
    failures.push(target);
  }
  if (!failures.length) return 0;
  console.error(`error: ${failures.length} target${failures.length === 1 ? "" : "s"} failed:`);
  for (const target of failures) console.error(`    ${target}`);
  return 101;
}

function rerun(settings, heading = "", exe) {
  const source = stripVTControlCharacters(heading).match(/Running (?:unittests )?([^ ]+?)\.rs /)?.[1];
  const name = path.basename(exe).replace(/-[0-9a-f]+$/, "");
  const pkg = settings.CARGO_PKG_NAME;
  let flag = `--test ${name}`;
  if (source === "src/lib" || (!source && name === pkg.replaceAll("-", "_"))) flag = "--lib";
  else if (source === "src/main" || source?.startsWith("src/bin/")) flag = `--bin ${name}`;
  else if (source?.startsWith("examples/")) flag = `--example ${name}`;
  else if (source?.startsWith("benches/")) flag = `--bench ${name}`;
  return `-p ${pkg} ${flag}`;
}

// Forward cancellation to lockf. heavy.sh supervises the whole process group
// during both phases, including any residents left behind by a test.
async function job(command, options = {}, setup = () => {}) {
  const child = spawn(heavy, command, { stdio: "inherit", ...options });
  const signals = ["SIGINT", "SIGHUP", "SIGTERM"];
  const stop = signal => child.kill(signal);
  for (const signal of signals) process.on(signal, stop);
  setup(child);
  const status = await new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("close", (code, signal) => resolve(code ?? 128 + os.constants.signals[signal]));
  });
  for (const signal of signals) process.off(signal, stop);
  return status;
}

// Archive only accepts build options. Keep nextest's test filters, reporting
// options and trailing test arguments on run. Unknown options stay with the
// original command so an option's value can never become a different filter.
function nextestOptions([subcommand, ...args]) {
  if (subcommand !== "run") return;
  const build = [], run = [];
  while (args.length) {
    const arg = args.shift();
    if (arg === "--") {
      run.push(arg, ...args);
      break;
    }
    const [key] = arg.split("=");
    let list;
    if (["-p", "--package", "--exclude", "--features", "-F", "--test", "--bin",
         "--example", "--bench", "--build-jobs", "--cargo-profile"].includes(key)) {
      list = build;
    } else if (["-E", "--filterset", "--filter-expr", "--test-threads", "-j",
                "--retries", "--run-ignored", "--status-level", "--final-status-level",
                "--success-output", "--failure-output", "--partition"].includes(key)) {
      list = run;
    } else if (["--workspace", "--lib", "--bins", "--tests", "--examples", "--benches",
                "--all-targets", "--all-features", "--no-default-features", "--release",
                "--locked", "--frozen", "--offline"].includes(arg)) {
      build.push(arg);
      continue;
    } else if (!arg.startsWith("-") || ["--no-capture", "--nocapture", "--no-fail-fast",
                                        "--fail-fast", "--no-progress"].includes(arg)) {
      run.push(arg);
      continue;
    } else {
      return;
    }
    list.push(arg);
    if (arg === key) {
      if (!args.length || args[0].startsWith("-")) return;
      list.push(args.shift());
    }
  }
  return { build, run };
}

function testThreads() {
  // Memory may have changed while we waited for an execution slot.
  const free = spawnSync("sysctl", ["-n", "kern.memorystatus_level"], { encoding: "utf8" });
  if (free.status === 0 && Number(free.stdout) < Number(env.KUVO_HEAVY_TIGHT || 40)) {
    return String(Math.max(1, Math.floor(os.cpus().length / 2)));
  }
}

function execute(plan) {
  return job(["box", process.execPath, import.meta.filename, "execute"], {
    env: { ...env, KUVO_HEAVY_LIMIT: env.KUVO_HEAVY_LIMIT || "90m" },
    stdio: ["inherit", "inherit", "inherit", "pipe"],
  }, child => {
    // The queue may refuse the job (KUVO_HEAVY_WAIT=0) without reading.
    child.stdio[3].on("error", error => {
      if (error.code !== "EPIPE" && error.code !== "ECONNRESET") throw error;
    });
    child.stdio[3].end(JSON.stringify(plan));
  });
}

function customRunner() {
  const dirs = [env.CARGO_HOME || path.join(os.homedir(), ".cargo")];
  for (let dir = process.cwd(); dir !== path.dirname(dir); dir = path.dirname(dir)) {
    dirs.push(path.join(dir, ".cargo"));
  }
  return dirs.some(dir => ["config", "config.toml"].some(name => {
    const file = path.join(dir, name);
    return fs.existsSync(file) && /\brunner\s*=/.test(fs.readFileSync(file, "utf8"));
  }));
}

async function main(lane, args) {
  const compile = [lane, path.join(scripts, "cargo-worktree.sh"), lane];
  if (args[0] === "nextest") {
    const options = nextestOptions(args.slice(1));
    if (!options) return job([...compile, ...args]);
    const dir = temporaryFolder("kuvo-nextest-");
    try {
      const archive = ["--archive-file", path.join(dir, "tests.tar.zst")];
      const status = await job([...compile, "nextest", "archive", ...archive, ...options.build]);
      return status || await execute({ nextest: [...archive, ...options.run] });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
  let flags = args.slice(1, args.includes("--") ? args.indexOf("--") : undefined);
  // With no target selection Cargo runs rustdoc too, which compiles as it runs, so the whole test
  // run would stay in the build lane. Nothing here has doc tests: take the tests, and run them
  // outside it. An explicit --doc, runner or cross build is left alone.
  const selects = arg => /^--(lib|bins?|tests?|examples?|benches|bench|all-targets|doc)(=|$)/.test(arg);
  if (args[0] === "test" && !flags.some(selects)) {
    args = ["test", "--tests", ...args.slice(1)];
    flags = ["--tests", ...flags];
  }
  const host = spawnSync("rustc", ["-vV"], { encoding: "utf8" }).stdout?.match(/^host: (.+)$/m)?.[1];
  const runner = host && "CARGO_TARGET_" + host.replaceAll("-", "_").toUpperCase() + "_RUNNER";
  if (!runner || env[runner] || customRunner() || env.CARGO_BUILD_TARGET ||
      env.CARGO_TARGET_DIR || env.CARGO_BUILD_TARGET_DIR || env.CARGO_BUILD_BUILD_DIR ||
      !flags.some(arg => /^--(lib|bins?|tests?|examples?|benches|bench|all-targets)(=|$)/.test(arg)) ||
      flags.some(arg => /^--(doc|no-run|config|target|target-dir|build-dir|message-format|help)(=|$)/.test(arg))) {
    return job([...compile, ...args]);
  }
  const dir = temporaryFolder("kuvo-tests-");
  try {
    const tests = [], headings = [];
    const command = [process.execPath, import.meta.filename, "record", dir, runner, path.resolve("target")];
    if (command.some(word => /\s/.test(word))) return await job([...compile, ...args]);
    const buildEnv = { ...env, [runner]: command.join(" ") };
    if (process.stderr.isTTY && !env.NO_COLOR) buildEnv.CARGO_TERM_COLOR ||= "always";
    const status = await job([...compile, ...args], {
      env: buildEnv,
      stdio: ["inherit", "inherit", "pipe", "pipe"],
    }, child => {
      createInterface({ input: child.stderr }).on("line", line => {
        if (/^\s+Running .*\.rs \(/.test(stripVTControlCharacters(line))) headings.push(line);
        else console.error(line);
      });
      createInterface({ input: child.stdio[3] }).on("line", line => tests.push(JSON.parse(line)));
    });
    if (status || !tests.length) return status;
    tests.forEach((test, i) => { test.heading = headings[i]; });
    return await execute({ tests, keepGoing: flags.includes("--no-fail-fast") });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

if (mode === "record") record(args);
else if (mode === "execute") process.exitCode = runTests();
else process.exitCode = await main(mode, args);
