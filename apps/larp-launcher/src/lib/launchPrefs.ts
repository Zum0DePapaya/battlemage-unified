import type { HardwareInfo, LaunchPrefs } from "../ipc-contract.ts";

/**
 * Discrete 8 GB Intel Arc Alchemist (Xe-HPG, 0x56xx, <= 9216 MiB VRAM, non-UMA)
 * defaults to Lite RT (`LARP_RT=gi`) when `launch.liteRt` is unset.
 * Battlemage (B580/B570), Lunar Lake (UMA), A770 16 GB, NVIDIA, and AMD stay Full RT.
 */
export function defaultLiteRtForHardware(hw: HardwareInfo | null | undefined): boolean {
  if (!hw) return false;
  const isAlchemist = hw.vendorId === 0x8086 && (hw.deviceId & 0xff00) === 0x5600;
  return isAlchemist && !hw.isUma && hw.vramMb > 0 && hw.vramMb <= 9216;
}

export function effectiveLiteRt(
  launch: Pick<LaunchPrefs, "liteRt"> | null | undefined,
  hw: HardwareInfo | null | undefined,
): boolean {
  if (typeof launch?.liteRt === "boolean") {
    return launch.liteRt;
  }
  return defaultLiteRtForHardware(hw);
}

export type DispatchOverlapMode = "off" | "skinning" | "all";

export function normalizeDispatchOverlap(
  pref: string | null | undefined,
): DispatchOverlapMode | null {
  switch (pref?.trim().toLowerCase()) {
    case "off":
      return "off";
    case "skinning":
      return "skinning";
    case "all":
      return "all";
    default:
      return null;
  }
}

/**
 * Intel Arc GPUs (`vendorId === 0x8086`: Battlemage, Alchemist, Lunar Lake/UMA) default to
 * `"skinning"` for `LARP_DISPATCH_OVERLAP`; non-Intel GPUs always default to `"off"`.
 */
export function defaultDispatchOverlapForHardware(
  hw: HardwareInfo | null | undefined,
): DispatchOverlapMode {
  return hw?.vendorId === 0x8086 ? "skinning" : "off";
}

export function effectiveDispatchOverlap(
  launch: Pick<LaunchPrefs, "dispatchOverlap"> | null | undefined,
  hw: HardwareInfo | null | undefined,
): DispatchOverlapMode {
  if (hw?.vendorId !== 0x8086) {
    return "off";
  }
  return (
    normalizeDispatchOverlap(launch?.dispatchOverlap) ??
    defaultDispatchOverlapForHardware(hw)
  );
}

const CUSTOM_ENV_KEY_RE = /^LARP_[A-Z0-9_]+$/;

export const CUSTOM_ENV_PATH_DENYLIST = new Set([
  "LARP_GAME_DIR",
  "LARP_DATA_DIR",
  "LARP_CACHE_DIR",
  "LARP_SHADER_REPLACE",
  "LARP_XESS_PATH",
  "LARP_FSR_PATH",
  "LARP_DLSS_PATH",
  "LARP_STREAMLINE_DIR",
]);

export const CUSTOM_ENV_TRAP_DENYLIST = new Set([
  "LARP_UAV_ORDER",
  "LARP_BARRIER_NARROW",
  "LARP_OPT_BUFFER_BARRIERS",
  "LARP_FAST_LEGACY_MUL",
  "LARP_KEEP_GRAPHICS_PIPELINES",
]);

export interface CustomEnvParseResult {
  env: Record<string, string>;
  error: string | null;
  warnings: string[];
}

export function formatCustomEnvText(env: Record<string, string> | null | undefined): string {
  if (!env) return "";
  return Object.keys(env)
    .sort()
    .map((k) => `${k}=${env[k]}`)
    .join("\n");
}

export function parseAndValidateCustomEnvText(text: string): CustomEnvParseResult {
  const env: Record<string, string> = {};
  const warnings: string[] = [];
  const lines = text.split(/\r?\n/);

  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i];
    if (rawLine.includes("\0")) {
      return { env: {}, error: `Line ${i + 1}: NUL characters are not allowed.`, warnings };
    }
    const line = rawLine.trim();
    if (!line || line.startsWith("#") || line.startsWith(";")) {
      continue;
    }
    const eq = line.indexOf("=");
    if (eq < 0) {
      return {
        env: {},
        error: `Line ${i + 1}: expected KEY=VALUE format (e.g. LARP_SDL=0).`,
        warnings,
      };
    }
    const key = line.slice(0, eq).trim();
    const val = line.slice(eq + 1).trim();
    if (!CUSTOM_ENV_KEY_RE.test(key)) {
      return {
        env: {},
        error: `Line ${i + 1}: invalid env var '${key}' (must match ^LARP_[A-Z0-9_]+$).`,
        warnings,
      };
    }
    if (!val) {
      return {
        env: {},
        error: `Line ${i + 1}: value for ${key} cannot be empty.`,
        warnings,
      };
    }
    if (CUSTOM_ENV_PATH_DENYLIST.has(key)) {
      return {
        env: {},
        error: `${key} is managed by the launcher and cannot be overridden here.`,
        warnings,
      };
    }
    if (CUSTOM_ENV_TRAP_DENYLIST.has(key)) {
      return {
        env: {},
        error: `${key} is blocked due to proven stability or rendering regressions.`,
        warnings,
      };
    }
    const lowerVal = val.toLowerCase();
    if (
      key === "LARP_RT" &&
      (lowerVal === "0" ||
        lowerVal === "off" ||
        lowerVal === "false" ||
        lowerVal === "no" ||
        lowerVal === "none" ||
        lowerVal === "disabled")
    ) {
      return {
        env: {},
        error: "LARP_RT=off/0/false is blocked. Use the Lite RT toggle (LARP_RT=gi) instead.",
        warnings,
      };
    }
    if (key === "LARP_NO_LIVE_QUADS" && lowerVal === "all") {
      return {
        env: {},
        error: "LARP_NO_LIVE_QUADS=all is blocked due to proven Wave32/Xe2 regressions.",
        warnings,
      };
    }
    if (key === "LARP_LIST_CUT") {
      const parsed = Number(val);
      if (Number.isFinite(parsed) && parsed > 192) {
        warnings.push(
          "LARP_LIST_CUT > 192 is unsafe on Intel Arc Battlemage (64 KiB batch-buffer limit); use only for Alchemist A/B testing.",
        );
      } else {
        warnings.push("LARP_LIST_CUT is an advanced A/B tuning override.");
      }
    }
    env[key] = val;
  }

  return { env, error: null, warnings };
}
