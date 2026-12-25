import type { PinWarning } from "@/types";

export const VAULT_SAVE_ERROR_PREFIX = "Deleted but vault save failed: ";

export function isVaultSaveError(error: string | undefined): boolean {
  return error?.startsWith(VAULT_SAVE_ERROR_PREFIX) ?? false;
}

/** The deletion results are in; only saving the shorter list failed. */
export class SavedListSaveError extends Error {}

export const DELETED_ITEMS_NOT_SAVED_COPY =
  "The saved list was not updated. Deleted items may still be listed at the next start.";

export const REMOVED_ITEMS_NOT_SAVED_COPY =
  "The saved list was not updated. Removed items may return at the next start.";

export const PIN_WARNING_COPY: Record<PinWarning, string> = {
  pin_changed_with_error:
    "The PIN was changed, but an error occurred while saving the change. It may be lost after a power cut.",
};

export const PIN_CHANGED_LIST_NOT_SAVED_COPY =
  "The PIN was changed, but the saved list could not be saved afterwards.";

export const SAVED_LIST_ERASE_FAILED_COPY =
  "The old saved list could not be erased. Parts of it may remain on this drive.";
