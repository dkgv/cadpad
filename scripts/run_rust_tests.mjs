// Nextest isolates tests in separate processes. Run the placement module together
// so its repeated screw/nut searches share the engine's in-memory cache.
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";

const [threads, partition] = process.argv.slice(2);
const placement = "requirements::placed::tests::";
const options = { stdio: "inherit" };

// Extract under ./target so the tests can find the worker, guardian and bridge.
const nextest = spawnSync("cargo", [
  "nextest", "run", "--profile", "ci",
  "--archive-file", "nextest-archive.tar.zst",
  "--extract-to", ".", "--extract-overwrite", "--workspace-remap", ".",
  "--test-threads", threads,
  "-E", `not (binary_id(=cadpad-core) and test(~${placement}))`,
  ...(partition ? ["--partition", `slice:${partition}`] : []),
], options);
if (nextest.error) throw nextest.error;
process.exitCode = nextest.status ?? 1;

// Still report placement failures when an unrelated nextest test fails.
if (!partition || partition.startsWith("1/")) {
  const metadata = JSON.parse(readFileSync("target/nextest/binaries-metadata.json", "utf8"));
  const original = metadata["rust-binaries"]["cadpad-core"]["binary-path"];
  const relative = path.relative(metadata["rust-build-meta"]["target-directory"], original);
  const binary = path.resolve("target", relative);
  const list = spawnSync(binary, ["--list", placement], { encoding: "utf8" });
  if (list.error) throw list.error;
  if (list.status !== 0 || !list.stdout.includes(placement)) {
    throw new Error(`No placement tests found in ${binary}: ${list.stderr}`);
  }
  const result = spawnSync(binary, [placement, "--test-threads", threads], options);
  if (result.error) throw result.error;
  if (result.status !== 0) process.exitCode = 1;
}
