import { readFileSync, writeFileSync } from "node:fs";

function tagVersion(tag) {
  const match = /^fork-v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(tag);
  if (!match) throw new Error(`Expected a release tag like fork-v1.3.9, got "${tag}"`);

  const [major, minor, patch] = match.slice(1).map(Number);
  const versionCode = major * 1_000_000 + minor * 1_000 + patch;
  if (minor > 999 || patch > 999 || versionCode < 1 || versionCode > 2_100_000_000) {
    throw new Error(`Version in ${tag} is out of range for Android versionCode`);
  }
  return { version: match.slice(1).join("."), versionCode };
}

const [command, tag, latest] = process.argv.slice(2);
const current = tagVersion(tag);

switch (command) {
  case "validate": {
    const packageVersion = JSON.parse(readFileSync("package.json", "utf8")).version;
    const tauriVersion = JSON.parse(readFileSync("src-tauri/tauri.conf.json", "utf8")).version;
    const cargo = readFileSync("src-tauri/Cargo.toml", "utf8");
    const cargoVersion = cargo.split(/^\[/m)[1]?.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
    if ([packageVersion, tauriVersion, cargoVersion].some((v) => v !== current.version)) {
      throw new Error(`Set package.json, tauri.conf.json and Cargo.toml to ${current.version} before tagging`);
    }
    console.log(`version=${current.version}\nversion_code=${current.versionCode}`);
    break;
  }
  case "manifest": {
    if (latest && current.versionCode <= tagVersion(latest).versionCode) {
      throw new Error(`Release ${tag} must be newer than ${latest}`);
    }
    const appImage = `HelixNotes_${current.version}_amd64.AppImage`;
    const signature = readFileSync(`dist/${appImage}.sig`, "utf8").trim();
    if (!signature) throw new Error(`Empty signature for ${appImage}`);
    const manifest = {
      version: current.version,
      platforms: {
        "linux-x86_64": {
          url: `https://github.com/${process.env.GH_REPO}/releases/download/${tag}/${appImage}`,
          signature,
        },
      },
    };
    writeFileSync("dist/latest.json", JSON.stringify(manifest, null, 2) + "\n");
    break;
  }
  default:
    throw new Error(`Unknown release command "${command}"`);
}
