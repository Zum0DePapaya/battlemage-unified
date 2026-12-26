/**
 * Unified console profile resolver and unambiguous active graphics preset
 * detection shared by PlayPage, GraphicsPage, and launcher unit tests.
 */

import type { PresetId } from "../ipc-contract";

export type ConsoleProfileId = "series-s" | "series-x";

/**
 * Resolves the effective console profile (`series-s` or `series-x`) from
 * launch override and `menu_style.ini`. Defaults consistently to `"series-s"`
 * when missing or unrecognized (matching `larp-game` defaults).
 */
export function resolveConsoleProfile(
  launchOverride?: string | null,
  menuConsole?: string | null,
): ConsoleProfileId {
  const raw = (launchOverride ?? menuConsole ?? "").trim().toLowerCase();
  return raw === "series-x" ? "series-x" : "series-s";
}

export function formatConsoleProfileLabel(profile: ConsoleProfileId): "Series S" | "Series X" {
  return profile === "series-x" ? "Series X" : "Series S";
}

/**
 * Unambiguously detects the active preset from `settings.ini` values and the
 * resolved console profile, distinguishing `low` from `b580Smooth` via their
 * actual diverging fields (`object_detail_distance`, `hair_gpu_memory_budget`,
 * `motion_blur`, `frame_rate`, `console`) and returning `"custom"` when
 * settings are partial or ambiguous.
 */
export function detectActivePreset(
  settings: Record<string, string | undefined> | null | undefined,
  consoleProfile: ConsoleProfileId,
): PresetId | "custom" {
  const s = settings ?? {};
  const norm = (key: string) => (s[key] ?? "").trim().toLowerCase();
  const isDefault = (v: string) => v === "" || v === "default";

  const gi = norm("global_illumination_quality");
  const lighting = norm("lighting_quality");
  const dirShadow = norm("directional_shadow_quality");
  const localShadow = norm("local_shadow_quality");
  const softShadow = norm("shadow_soft_shadows");
  const rtDyn = norm("rt_dynamic_shadows");
  const refl = norm("reflection_quality");
  const vol = norm("volumetrics_quality");
  const waterLight = norm("water_lighting_quality");
  const wx = norm("water_reflection_res_x");
  const bvh = norm("bvh_quality");
  const objDist = norm("object_detail_distance");
  const hairMem = norm("hair_gpu_memory_budget");
  const motionBlur = norm("motion_blur");
  const frameRate = norm("frame_rate");

  // 1. Native console parity profiles (Series S / Series X):
  // core graphics overrides are unset or "default".
  if (
    isDefault(gi) &&
    isDefault(lighting) &&
    isDefault(dirShadow) &&
    isDefault(localShadow) &&
    isDefault(refl) &&
    isDefault(vol) &&
    isDefault(bvh)
  ) {
    return consoleProfile === "series-x" ? "seriesX" : "seriesS";
  }

  // 2. PS5 Pro (Series X base + high-RT/water/BVH overrides).
  if (
    consoleProfile === "series-x" &&
    gi === "high" &&
    lighting === "high" &&
    dirShadow === "high" &&
    localShadow === "high" &&
    refl === "high" &&
    vol === "medium" &&
    bvh === "ultra" &&
    waterLight === "high"
  ) {
    return "ps5Pro";
  }

  // 3. B580 Smooth vs shared Low (both share gi=medium, dirShadow=medium,
  //    lighting=low, localShadow=low, refl=low, vol=low, rtDyn=off, wx=512;
  //    B580 Smooth uniquely sets console=series-s, object_detail_distance=1,
  //    hair_gpu_memory_budget=high, motion_blur=off, frame_rate=60, whereas
  //    shared Low sets object_detail_distance=0.75).
  const lowSharedCore =
    gi === "medium" &&
    lighting === "low" &&
    dirShadow === "medium" &&
    localShadow === "low" &&
    refl === "low" &&
    vol === "low" &&
    rtDyn === "off" &&
    wx === "512";

  if (lowSharedCore) {
    if (
      consoleProfile === "series-s" &&
      objDist === "1" &&
      hairMem === "high" &&
      motionBlur === "off" &&
      frameRate === "60"
    ) {
      return "b580Smooth";
    }
    if (objDist === "0.75" && (isDefault(softShadow) || softShadow === "low")) {
      return "low";
    }
    return "custom";
  }

  // 4. Shared Medium tier.
  if (
    gi === "medium" &&
    lighting === "medium" &&
    dirShadow === "medium" &&
    localShadow === "medium" &&
    refl === "medium" &&
    vol === "medium" &&
    rtDyn === "on" &&
    wx === "1024"
  ) {
    return "medium";
  }

  // 5. Shared High tier.
  if (
    gi === "high" &&
    lighting === "high" &&
    dirShadow === "high" &&
    localShadow === "high" &&
    refl === "high" &&
    vol === "high" &&
    rtDyn === "on" &&
    wx === "1024"
  ) {
    return "high";
  }

  // 6. Shared Ultra tier (`QUALITY_PRESETS` "ultra" keeps GI at "high").
  if (
    gi === "high" &&
    lighting === "ultra" &&
    dirShadow === "ultra" &&
    localShadow === "ultra" &&
    refl === "ultra" &&
    vol === "ultra" &&
    rtDyn === "on" &&
    wx === "2048"
  ) {
    return "ultra";
  }

  return "custom";
}
