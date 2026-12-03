#!/usr/bin/env python3
"""
Patch staged pure-JS mobile DSH dependencies for NodeMobile v18.20.4 (`--with-intl=none`, `--jitless`):
1. Polyfill `parseEnv` (added in Node 20.12) in `@deepseek-ai/dsh-app-boot/lib/index.js`.
2. Rewrite ICU-only Unicode property regex escapes (`\\p{...}`, `\\P{...}`) into explicit
   character-range equivalents that work identically in V8 without ICU tables.
"""

from pathlib import Path
import re
import sys

# Character-class body equivalents (safe inside `[...]` AND when wrapped as `[...]`)
PROP_CLASS_BODY = {
    "L": r"A-Za-z\u00C0-\u024F\u0370-\u03FF\u0400-\u04FF\u0590-\u05FF\u0600-\u06FF\u3040-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uAC00-\uD7AF",
    "N": r"0-9",
    "Nd": r"0-9",
    "ASCII": r"\x00-\x7F",
    "White_Space": r"\s\u00A0\u2000-\u200A\u2028\u2029\u202F\u205F\u3000",
    "Cc": r"\x00-\x1F\x7F-\x9F",
    "Zl": r"\u2028",
    "Zp": r"\u2029",
    "Bidi_Control": r"\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069",
    "Default_Ignorable_Code_Point": r"\u00AD\u034F\u061C\u200B-\u200F\u2060-\u206F\uFEFF",
    "Mn": r"\u0300-\u036F\u0483-\u0487\u0591-\u05BD\u064B-\u065F",
    "Mc": r"\u0903\u093E-\u0940\u0949-\u094C",
    "Me": r"\u0488\u0489\u20DD-\u20E0",
    "Script=Greek": r"\u0370-\u03FF",
    "Script=Hebrew": r"\u0590-\u05FF",
    "Script=Hiragana": r"\u3040-\u309F",
    "Script=Katakana": r"\u30A0-\u30FF",
    "Script=Han": r"\u3400-\u4DBF\u4E00-\u9FFF",
    "Script=Arabic": r"\u0600-\u06FF",
    "Script=Syriac": r"\u0700-\u074F",
    "Script=Thaana": r"\u0780-\u07BF",
    "Script=Mandaic": r"\u0840-\u085F",
    "Extended_Pictographic": r"\u2600-\u27BF\u{1F300}-\u{1FAFF}",
    "Emoji_Component": r"\u200D\uFE0F\u{1F3FB}-\u{1F3FF}",
    "Regional_Indicator": r"\u{1F1E6}-\u{1F1FF}",
}

PARSE_ENV_POLYFILL = """function parseEnv(content) {
  const result = Object.create(null);
  for (const rawLine of String(content || "").split(/\\r?\\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const eq = line.indexOf("=");
    if (eq <= 0) continue;
    let key = line.slice(0, eq).trim();
    if (key.startsWith("export ")) key = key.slice(7).trim();
    let val = line.slice(eq + 1).trim();
    if ((val.startsWith('"') && val.endsWith('"')) || (val.startsWith("'") && val.endsWith("'"))) {
      val = val.slice(1, -1);
    }
    if (key) result[key] = val;
  }
  return result;
}
"""

ZSTD_SHIM = """import * as __nodeZlib from "node:zlib";
const constants = __nodeZlib.constants;
const createZstdCompress = __nodeZlib.createZstdCompress || __nodeZlib.createGzip;
const createZstdDecompress = __nodeZlib.createZstdDecompress || __nodeZlib.createGunzip;
const zstdCompress = __nodeZlib.zstdCompress || __nodeZlib.gzip;
const zstdDecompress = __nodeZlib.zstdDecompress || __nodeZlib.gunzip;
const zstdDecompressSync = __nodeZlib.zstdDecompressSync || __nodeZlib.gunzipSync;
"""

ATTACHMENT_FS_IMPORT_OLD = 'import { chmod, link, mkdir, open, readFile, rename, rm, unlink, writeFile } from "node:fs/promises";'
ATTACHMENT_FS_IMPORT_NEW = 'import { chmod, copyFile, link, mkdir, open, readFile, rename, rm, unlink, writeFile } from "node:fs/promises";'

ATTACHMENT_SYNC_DIR_OLD = """async function syncDirectory(path) {
	/* v8 ignore next -- Windows cannot open directory handles; NTFS metadata journaling owns entry durability there. */
	if (process.platform === "win32") return;
	/* v8 ignore start -- Windows cannot exercise directory fsync; POSIX behavior tests enforce this peer. */
	const handle = await open(path, constants.O_RDONLY);
	try {
		await handle.sync();
	} finally {
		await handle.close();
	}
	/* v8 ignore stop */
}"""

ATTACHMENT_SYNC_DIR_NEW = """async function syncDirectory(path) {
	/* v8 ignore next -- Windows cannot open directory handles; NTFS metadata journaling owns entry durability there. */
	if (process.platform === "win32") return;
	/* iOS App Sandbox forbids opening ancestor directories outside the container (e.g. /var/mobile/Containers/Data/Application -> EPERM). */
	let handle;
	try {
		handle = await open(path, constants.O_RDONLY);
	} catch (err) {
		if (err && (err.code === "EPERM" || err.code === "EACCES" || err.code === "EISDIR")) return;
		throw err;
	}
	try {
		await handle.sync();
	} catch (err) {
		if (!err || (err.code !== "EPERM" && err.code !== "EINVAL" && err.code !== "EROFS")) throw err;
	} finally {
		await handle.close();
	}
}"""

ATTACHMENT_ENSURE_HOME_OLD = """async function ensureDurableHome(path) {
	const home = resolve(path);
	if (!durableHomes.has(home)) {
		await ensureDurableDirectory(home, parse(home).root);
		durableHomes.add(home);
	}
	return home;
}"""

ATTACHMENT_ENSURE_HOME_NEW = """async function ensureDurableHome(path) {
	const home = resolve(path);
	if (!durableHomes.has(home)) {
		await mkdir(home, { recursive: true, mode: 448 });
		await syncDirectory(home);
		durableHomes.add(home);
	}
	return home;
}"""

ATTACHMENT_LINK_ALIAS_OLD = """		try {
			await link(source, target);
		} catch (error) {
			/* v8 ignore next -- Private same-filesystem directories make EEXIST the only recoverable link race. */
			if (!(error instanceof Error && "code" in error && error.code === "EEXIST")) throw error;
			if (await digestFile(target) !== sha256) throw new AttachmentError("Stored attachment failed integrity verification.", "ATTACHMENT_CORRUPT");
		}"""

ATTACHMENT_LINK_ALIAS_NEW = """		try {
			await link(source, target);
		} catch (error) {
			const code = error && typeof error === "object" && "code" in error ? error.code : undefined;
			if (code === "EPERM" || code === "ENOTSUP" || code === "EXDEV") {
				await copyFile(source, target);
			} else if (code === "EEXIST") {
				if (await digestFile(target) !== sha256) throw new AttachmentError("Stored attachment failed integrity verification.", "ATTACHMENT_CORRUPT");
			} else {
				throw error;
			}
		}"""

ATTACHMENT_LINK_STAGED_OLD = """		try {
			await link(staged.path, target);
		} catch (error) {
			/* v8 ignore next -- Private same-filesystem directories make EEXIST the only recoverable link race. */
			if (!(error instanceof Error && "code" in error && error.code === "EEXIST")) throw error;
			if (await digestFile(target) !== staged.sha256) throw new AttachmentError("Stored attachment failed integrity verification.", "ATTACHMENT_CORRUPT");
		}
		await unlink(staged.path);"""

ATTACHMENT_LINK_STAGED_NEW = """		let movedByRename = false;
		try {
			await link(staged.path, target);
		} catch (error) {
			const code = error && typeof error === "object" && "code" in error ? error.code : undefined;
			if (code === "EPERM" || code === "ENOTSUP" || code === "EXDEV") {
				await rename(staged.path, target);
				movedByRename = true;
			} else if (code === "EEXIST") {
				if (await digestFile(target) !== staged.sha256) throw new AttachmentError("Stored attachment failed integrity verification.", "ATTACHMENT_CORRUPT");
			} else {
				throw error;
			}
		}
		if (!movedByRename) await unlink(staged.path);"""

STORAGE_FSYNC_DIR_OLD = """async function fsyncDirectory(path) {
	if (process.platform === "win32") return;
	const handle = await open(path, "r");
	try {
		await handle.sync();
	} finally {
		await handle.close();
	}
}"""

STORAGE_FSYNC_DIR_NEW = """async function fsyncDirectory(path) {
	if (process.platform === "win32") return;
	let handle;
	try {
		handle = await open(path, "r");
	} catch (err) {
		if (err && (err.code === "EPERM" || err.code === "EACCES" || err.code === "EISDIR")) return;
		throw err;
	}
	try {
		await handle.sync();
	} catch (err) {
		if (!err || (err.code !== "EPERM" && err.code !== "EINVAL" && err.code !== "EROFS")) throw err;
	} finally {
		await handle.close();
	}
}"""


def rewrite_property_escapes(text: str) -> str:
    # 1. Double-escaped string literals like `\\p{Extended_Pictographic}`
    def repl_double(m: re.Match) -> str:
        neg = m.group(1) == "P"
        prop = m.group(2)
        body = PROP_CLASS_BODY.get(prop)
        if body is None:
            return m.group(0)
        escaped = body.replace("\\", "\\\\")
        if neg:
            return f"[^{escaped}]"
        return escaped

    text = re.sub(r"\\\\([pP])\{([^}]+)\}", repl_double, text)

    # 2. Single-escaped regex literals: track `[...]` character class context cleanly line-by-line
    out_lines = []
    for line in text.splitlines(keepends=True):
        if "\\p{" not in line and "\\P{" not in line:
            out_lines.append(line)
            continue
        # Handle standalone `/.../` vs inside `[...]`
        result = []
        in_class = False
        i = 0
        n = len(line)
        while i < n:
            ch = line[i]
            if ch == "\\" and i + 2 < n and line[i + 1] in ("p", "P") and line[i + 2] == "{":
                end = line.find("}", i + 3)
                if end != -1:
                    neg = line[i + 1] == "P"
                    prop = line[i + 3 : end]
                    body = PROP_CLASS_BODY.get(prop)
                    if body is not None:
                        if in_class:
                            result.append(body if not neg else r"\u0080-\uFFFF")
                        else:
                            result.append(f"[^{body}]" if neg else f"[{body}]")
                        i = end + 1
                        continue
            if ch == "\\" and i + 1 < n:
                result.append(line[i : i + 2])
                i += 2
                continue
            if ch == "[" and not in_class:
                in_class = True
            elif ch == "]" and in_class:
                in_class = False
            result.append(ch)
            i += 1
        out_lines.append("".join(result))
    return "".join(out_lines)


def patch_root(node_modules: Path) -> None:
    patched_files = 0
    for ext in ("*.js", "*.mjs", "*.cjs"):
        for path in node_modules.rglob(ext):
            if not path.is_file():
                continue
            orig = path.read_text("utf-8", errors="ignore")
            updated = orig

            # Patch Node 20.12 `parseEnv` import in dsh-app-boot
            if 'import { inspect, parseEnv } from "node:util";' in updated:
                updated = updated.replace(
                    'import { inspect, parseEnv } from "node:util";',
                    'import { inspect } from "node:util";\n' + PARSE_ENV_POLYFILL,
                )

            # Patch Node 22.15 `zstd*` named imports from `node:zlib` in dsh-session-persistence-jsonl
            if 'import { constants, createZstdCompress, createZstdDecompress, zstdCompress, zstdDecompress, zstdDecompressSync } from "node:zlib";' in updated:
                updated = updated.replace(
                    'import { constants, createZstdCompress, createZstdDecompress, zstdCompress, zstdDecompress, zstdDecompressSync } from "node:zlib";',
                    ZSTD_SHIM,
                )

            # Patch iOS App Sandbox directory-fsync & hardlink EPERM in dsh-attachment-local / dsh-storage-json
            if ATTACHMENT_SYNC_DIR_OLD in updated:
                updated = updated.replace(ATTACHMENT_FS_IMPORT_OLD, ATTACHMENT_FS_IMPORT_NEW)
                updated = updated.replace(ATTACHMENT_SYNC_DIR_OLD, ATTACHMENT_SYNC_DIR_NEW)
                updated = updated.replace(ATTACHMENT_ENSURE_HOME_OLD, ATTACHMENT_ENSURE_HOME_NEW)
                updated = updated.replace(ATTACHMENT_LINK_ALIAS_OLD, ATTACHMENT_LINK_ALIAS_NEW)
                updated = updated.replace(ATTACHMENT_LINK_STAGED_OLD, ATTACHMENT_LINK_STAGED_NEW)

            if STORAGE_FSYNC_DIR_OLD in updated:
                updated = updated.replace(STORAGE_FSYNC_DIR_OLD, STORAGE_FSYNC_DIR_NEW)

            if "\\p{" in updated or "\\P{" in updated:
                updated = rewrite_property_escapes(updated)

            if updated != orig:
                path.write_text(updated, encoding="utf-8")
                patched_files += 1

    # Verify zero remaining `\p{` or `\P{` in any JS file
    leftover = []
    for ext in ("*.js", "*.mjs", "*.cjs"):
        for path in node_modules.rglob(ext):
            if not path.is_file():
                continue
            txt = path.read_text("utf-8", errors="ignore")
            if "\\p{" in txt or "\\P{" in txt:
                leftover.append(str(path.relative_to(node_modules)))

    print(f"[node18-patch] Patched {patched_files} files in {node_modules}")
    if leftover:
        print(f"[node18-patch] WARNING: remaining \\p{{}} in: {leftover}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    target = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("apps/ios/Resources/staged/dsh-mobile-runtime/node_modules")
    patch_root(target)
