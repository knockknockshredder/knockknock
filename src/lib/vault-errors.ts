export const VAULT_SAVE_ERROR_PREFIX = "Deleted but vault save failed: ";

export function isVaultSaveError(error: string | undefined): boolean {
  return error?.startsWith(VAULT_SAVE_ERROR_PREFIX) ?? false;
}

export const SAVED_LIST_ERASE_FAILED_COPY =
  "The old saved list could not be erased. Parts of it may remain on this drive.";
