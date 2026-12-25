// src/lib/trash-copy.ts
import { isMacOS, isWindows } from "@/lib/utils";
import type { TrashReason } from "@/types";

export function binName(): string {
  return isWindows() ? "Recycle Bin" : "Trash";
}

export function binReasonCopy(reason: TrashReason): string {
  switch (reason) {
    case "permission_denied":
      return isMacOS()
        ? "Access denied — allow Full Disk Access in System Settings"
        : "Access denied";
    case "link":
      return "Location is a link";
    case "not_a_directory":
      return "Location is not a folder";
    case "io":
      return "Could not read location";
  }
}
