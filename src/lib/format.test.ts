import { describe, expect, it } from "vitest";
import { formatBytes, formatRamMb, formatUptime, loaderLabel, progressLabel, slotsSummary } from "./format";

describe("format", () => {
  it("preset slots grouped by version in their order", () => {
    expect(slotsSummary(["1.21.11", "1.21.11", "1.8.9"])).toBe("2 \u00d7 1.21.11 + 1 \u00d7 1.8.9");
    expect(slotsSummary(["1.8.9", "1.21.11", "1.8.9"])).toBe("2 \u00d7 1.8.9 + 1 \u00d7 1.21.11");
    expect(slotsSummary([])).toBe("");
  });

  it("bytes in GB with a decimal comma, small ones in MB", () => {
    expect(formatBytes(3.75 * 1024 ** 3)).toBe("3,7 GB");
    expect(formatBytes(1024 ** 3)).toBe("1 GB");
    expect(formatBytes(300 * 1024 ** 2)).toBe("300 MB");
  });

  it("RAM in GB", () => {
    expect(formatRamMb(4096)).toBe("4 GB");
    expect(formatRamMb(4608)).toBe("4,5 GB");
  });

  it("uptime", () => {
    expect(formatUptime(30)).toBe("menos de 1 min");
    expect(formatUptime(12 * 60)).toBe("12 min");
    expect(formatUptime(3 * 3600 + 5 * 60)).toBe("3 h 5 min");
    expect(formatUptime(2 * 86400)).toBe("2 d");
    expect(formatUptime(2 * 86400 + 4 * 3600)).toBe("2 d 4 h");
  });

  it("labels", () => {
    expect(loaderLabel("fabric")).toBe("Fabric");
    expect(loaderLabel("lunar")).toBe("OptiFine");
    expect(progressLabel("Descargando", 3, 10)).toBe("Descargando 3 de 10");
    expect(progressLabel("Verificando", 0, 1)).toBe("Verificando");
  });
});
