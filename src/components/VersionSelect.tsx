import type { VersionView } from "../lib/api";
import { loaderLabel } from "../lib/format";
import { inputClass } from "./ui";

/** Whether Lunar still offers `version`. */
export const isListed = (versions: VersionView[], version: string) => versions.some((v) => v.id === version);

/** Lunar's versions. A saved one it dropped since shows as such and cannot be picked again. */
export function VersionSelect({
  id,
  label,
  versions,
  value,
  onChange,
}: {
  id?: string;
  label?: string;
  versions: VersionView[];
  value: string;
  onChange: (version: string) => void;
}) {
  const listed = isListed(versions, value);
  return (
    <select
      id={id}
      aria-label={label}
      aria-invalid={!listed}
      className={inputClass}
      value={value}
      onChange={(e) => onChange(e.target.value)}
    >
      {!listed && (
        <option value={value} disabled>
          {value} (no disponible)
        </option>
      )}
      {versions.map((v) => (
        <option key={v.id} value={v.id}>
          {v.id} ({loaderLabel(v.loader)})
        </option>
      ))}
    </select>
  );
}
