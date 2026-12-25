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

export const SAVED_LIST_ERASE_FAILED_COPY =
  "The old saved list could not be erased. Parts of it may remain on this drive.";
