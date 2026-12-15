// Numbers as the UI shows them (Spanish: decimal comma).

const oneDecimal = new Intl.NumberFormat("es-AR", { maximumFractionDigits: 1 });

/** 3_970_000_000 -> "3,7 GB"; below 1 GB in MB. */
export function formatBytes(bytes: number): string {
  const gb = bytes / 1024 ** 3;
  if (gb >= 1) return `${oneDecimal.format(Math.floor(gb * 10) / 10)} GB`;
  return `${Math.round(bytes / 1024 ** 2)} MB`;
}

/** 4096 -> "4 GB", 4608 -> "4,5 GB". */
export function formatRamMb(mb: number): string {
  return `${oneDecimal.format(mb / 1024)} GB`;
}

/** Seconds since start -> "menos de 1 min", "12 min", "3 h 5 min", "2 d 4 h". */
export function formatUptime(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const min = Math.floor(s / 60);
  if (min < 1) return "menos de 1 min";
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  if (h < 24) return min % 60 ? `${h} h ${min % 60} min` : `${h} h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d} d ${h % 24} h` : `${d} d`;
}

/** "fabric" -> "Fabric", "lunar" -> "OptiFine" (what Lunar ships for that loader). */
export function loaderLabel(loader: string): string {
  return loader === "fabric" ? "Fabric" : "OptiFine";
}

/** Download stage with counts: "Actualizando texturas 120 de 900". */
export function progressLabel(stage: string, done: number, total: number): string {
  return total > 1 ? `${stage} ${done} de ${total}` : stage;
}

/** Slots by version in their order: "2 × 1.21.11 + 1 × 1.8.9". */
export function slotsSummary(versions: string[]): string {
  const groups: [string, number][] = [];
  for (const v of versions) {
    const g = groups.find(([x]) => x === v);
    if (g) g[1] += 1;
    else groups.push([v, 1]);
  }
  return groups.map(([v, n]) => `${n} × ${v}`).join(" + ");
}
