import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

/** Where Homebrew and cargo install `diskdiet`. Raycast doesn't use your shell's PATH. */
export function findDiskdiet(): string | undefined {
  return ["/opt/homebrew/bin/diskdiet", "/usr/local/bin/diskdiet", join(homedir(), ".cargo/bin/diskdiet")].find((p) =>
    existsSync(p),
  );
}

export function run(args: string[]): Promise<string> {
  const bin = findDiskdiet();
  if (!bin) {
    return Promise.reject(new Error("diskdiet not found. Install it with: brew install anggerari/diskdiet/diskdiet"));
  }
  return new Promise((resolve, reject) => {
    execFile(bin, args, { maxBuffer: 64 * 1024 * 1024, timeout: 15 * 60 * 1000 }, (err, stdout, stderr) => {
      if (err) reject(new Error(stderr.trim() || err.message));
      else resolve(stdout);
    });
  });
}

export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}
