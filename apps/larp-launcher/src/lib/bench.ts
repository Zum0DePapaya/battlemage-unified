/**
 * Pure benchmark comparison helpers (environment parity, zone/KPI deltas,
 * and Discord Markdown export) shared by BenchmarkPage and unit tests.
 */

import type { BenchReportDto, BenchZoneDto } from "../ipc-contract";

export interface EnvParityResult {
  match: boolean;
  mismatches: string[];
}

export function computeEnvParity(
  runA: BenchReportDto | null,
  runB: BenchReportDto | null,
): EnvParityResult {
  if (!runA || !runB) return { match: true, mismatches: [] };
  const mismatches: string[] = [];
  const norm = (s: string | null | undefined) => (s ?? "").trim().toLowerCase();

  if (norm(runA.adapterName) !== norm(runB.adapterName)) {
    mismatches.push(
      `GPU: ${runA.adapterName ?? "unknown"} vs ${runB.adapterName ?? "unknown"}`,
    );
  }
  if (norm(runA.driverVersion) !== norm(runB.driverVersion)) {
    mismatches.push(
      `Driver: ${runA.driverVersion ?? "unknown"} vs ${runB.driverVersion ?? "unknown"}`,
    );
  }
  if (norm(runA.consoleProfile) !== norm(runB.consoleProfile)) {
    mismatches.push(`Console: ${runA.consoleProfile} vs ${runB.consoleProfile}`);
  }
  if (norm(runA.routeName) !== norm(runB.routeName)) {
    mismatches.push(`Route: ${runA.routeName} vs ${runB.routeName}`);
  }
  return { match: mismatches.length === 0, mismatches };
}

export interface ZoneComparisonRow {
  key: string;
  index: number;
  name: string;
  a: BenchZoneDto;
  b: BenchZoneDto | null;
  avgDeltaPct: number | null;
  avgDeltaFps: number | null;
  low1DeltaFps: number | null;
}

export function compareReportZones(
  runA: BenchReportDto | null,
  runB: BenchReportDto | null,
): ZoneComparisonRow[] {
  if (!runA) return [];
  const bByName = new Map<string, BenchZoneDto>();
  if (runB) {
    for (const z of runB.zones) {
      bByName.set(z.name.trim().toLowerCase(), z);
    }
  }
  return runA.zones.map((a) => {
    const b = bByName.get(a.name.trim().toLowerCase()) ?? null;
    const avgDeltaFps = b ? a.avgFps - b.avgFps : null;
    const avgDeltaPct = b && b.avgFps > 0 ? ((a.avgFps - b.avgFps) / b.avgFps) * 100 : null;
    const low1DeltaFps = b ? a.low1pctFps - b.low1pctFps : null;
    return {
      key: `${a.index}:${a.name}`,
      index: a.index,
      name: a.name,
      a,
      b,
      avgDeltaPct,
      avgDeltaFps,
      low1DeltaFps,
    };
  });
}

export function computeKpiDeltas(
  runA: BenchReportDto | null,
  runB: BenchReportDto | null,
) {
  const ta = runA?.total ?? null;
  const tb = runB?.total ?? null;
  const pct = (a: number, b: number) => (b > 0 ? ((a - b) / b) * 100 : null);
  return {
    avgFps: ta?.avgFps ?? null,
    avgDeltaPct: ta && tb ? pct(ta.avgFps, tb.avgFps) : null,
    low1Fps: ta?.low1pctFps ?? null,
    low1DeltaPct: ta && tb ? pct(ta.low1pctFps, tb.low1pctFps) : null,
    medianMs: ta?.medianMs ?? null,
    medianDeltaMs: ta && tb ? ta.medianMs - tb.medianMs : null,
    p99Ms: ta?.p99Ms ?? null,
    p99DeltaMs: ta && tb ? ta.p99Ms - tb.p99Ms : null,
  };
}

export function fmtSigned(n: number, digits = 1, suffix = ""): string {
  const sign = n > 0 ? "+" : "";
  return `${sign}${n.toFixed(digits)}${suffix}`;
}

/**
 * Assigns stable chronological run numbers (#1 = oldest, #N = newest)
 * sorted ascending by `timestampUtc` with `id` tie-breaker.
 */
export function assignBenchRunNumbers(
  reports: readonly Pick<BenchReportDto, "id" | "timestampUtc">[],
): Map<string, number> {
  const sorted = [...reports].sort((a, b) => {
    const ta = Date.parse(a.timestampUtc);
    const tb = Date.parse(b.timestampUtc);
    if (Number.isFinite(ta) && Number.isFinite(tb) && ta !== tb) {
      return ta - tb;
    }
    const tsCmp = a.timestampUtc.localeCompare(b.timestampUtc);
    if (tsCmp !== 0) return tsCmp;
    return a.id.localeCompare(b.id);
  });
  const numbers = new Map<string, number>();
  sorted.forEach((r, idx) => {
    numbers.set(r.id, idx + 1);
  });
  return numbers;
}

/**
 * Formats an ISO-8601 UTC timestamp in the user's local time as `MM-DD HH:mm`,
 * falling back safely to a trimmed slice if unparseable.
 */
export function formatLocalBenchTimestamp(timestampUtc: string): string {
  const raw = (timestampUtc ?? "").trim();
  if (!raw) return "—";
  const d = new Date(raw);
  if (!Number.isNaN(d.getTime())) {
    const pad2 = (n: number) => String(n).padStart(2, "0");
    return `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  }
  return raw.replace("T", " ").slice(0, 16);
}

/**
 * Concise run label: `#12 · 12-26 16:54 · bd6264e · 28.2 FPS`.
 */
export function formatBenchRunLabel(
  r: { commitSha: string; timestampUtc: string; total: { avgFps: number } | null },
  runNumber?: number,
): string {
  const prefix = runNumber != null ? `#${runNumber} · ` : "";
  const localTime = formatLocalBenchTimestamp(r.timestampUtc);
  const sha = (r.commitSha || "unknown").slice(0, 7);
  const fps = r.total ? `${r.total.avgFps.toFixed(1)} FPS` : "—";
  return `${prefix}${localTime} · ${sha} · ${fps}`;
}

export function formatDiscordMarkdown(
  runA: BenchReportDto,
  runB: BenchReportDto | null,
  runNumbers?: ReadonlyMap<string, number>,
): string {
  const rows = compareReportZones(runA, runB);
  const lines: string[] = [];
  const numA = runNumbers?.get(runA.id);
  const numB = runB ? runNumbers?.get(runB.id) : undefined;
  const tagA = numA != null ? ` (#${numA} · ${formatLocalBenchTimestamp(runA.timestampUtc)})` : "";
  const tagB =
    runB && numB != null ? ` (#${numB} · ${formatLocalBenchTimestamp(runB.timestampUtc)})` : "";
  lines.push(`**Battlemage Unified Benchmark — \`${runA.routeName}\`**`);
  lines.push(
    `Run A${tagA}: \`${runA.commitSha}\` (${runA.adapterName ?? "GPU?"}, ${runA.driverVersion ?? "drv?"}, \`${runA.consoleProfile}\`)`,
  );
  if (runB) {
    lines.push(
      `Baseline${tagB}: \`${runB.commitSha}\` (${runB.adapterName ?? "GPU?"}, ${runB.driverVersion ?? "drv?"}, \`${runB.consoleProfile}\`)`,
    );
  }
  lines.push("```");
  lines.push(
    runB
      ? "Zone                AVG FPS   1% LOW   DELTA     MED ms   P99 ms"
      : "Zone                AVG FPS   1% LOW   MED ms   P99 ms",
  );
  for (const r of rows) {
    const zName = r.name.slice(0, 18).padEnd(19);
    const avg = r.a.avgFps.toFixed(2).padStart(7);
    const low = r.a.low1pctFps.toFixed(2).padStart(8);
    const med = r.a.medianMs.toFixed(2).padStart(8);
    const p99 = r.a.p99Ms.toFixed(2).padStart(8);
    if (runB) {
      const d =
        r.avgDeltaPct != null
          ? fmtSigned(r.avgDeltaPct, 1, "%").padStart(7)
          : "      —";
      lines.push(`${zName} ${avg} ${low} ${d} ${med} ${p99}`);
    } else {
      lines.push(`${zName} ${avg} ${low} ${med} ${p99}`);
    }
  }
  if (runA.total) {
    const tName = "TOTAL".padEnd(19);
    const avg = runA.total.avgFps.toFixed(2).padStart(7);
    const low = runA.total.low1pctFps.toFixed(2).padStart(8);
    const med = runA.total.medianMs.toFixed(2).padStart(8);
    const p99 = runA.total.p99Ms.toFixed(2).padStart(8);
    if (runB?.total && runB.total.avgFps > 0) {
      const pct = ((runA.total.avgFps - runB.total.avgFps) / runB.total.avgFps) * 100;
      lines.push(`${tName} ${avg} ${low} ${fmtSigned(pct, 1, "%").padStart(7)} ${med} ${p99}`);
    } else {
      lines.push(`${tName} ${avg} ${low} ${med} ${p99}`);
    }
  }
  lines.push("```");
  return lines.join("\n");
}
