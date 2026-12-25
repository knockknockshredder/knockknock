import type { ShredFile } from "@/types";

/**
 * Targets that take part in the next deletion run: fresh pending items and
 * items whose last result was failed or not started. Blocked targets (no
 * result) and finished results are excluded.
 */
export function isNextRunTarget(file: ShredFile): boolean {
  if (file.root_result) {
    return (
      file.root_result.status === "failed" ||
      file.root_result.status === "not_started"
    );
  }
  return file.status === "pending";
}
