export const VAULT_SAVE_ERROR_PREFIX = "Deleted but vault save failed: ";

export function isVaultSaveError(error: string | undefined): boolean {
  return error?.startsWith(VAULT_SAVE_ERROR_PREFIX) ?? false;
}
