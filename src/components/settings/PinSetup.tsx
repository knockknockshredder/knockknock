// src/components/settings/PinSetup.tsx
//
// PIN setup dialog. Used both to set the initial PIN and to change an
// existing PIN (the backend replaces the stored hash on every setup).
// Digits-only enforcement lives at three layers:
//   1. Native keyboard (`inputMode="numeric"`, `pattern="[0-9]*"`)
//   2. onChange strip (`value.replace(/\D/g, "")`)
//   3. Backend `validate_pin_format` (authoritative)

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Lock, WarningCircle } from "@phosphor-icons/react";
import { useShred } from "@/contexts/ShredContext";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { MIN_PIN_LEN, MAX_PIN_LEN } from "@/lib/pin-constants";
import type { PinWarning } from "@/types";

interface PinSetupProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Called after the backend confirms `setup_pin` / `change_pin`. The
   *  argument is the newly-active PIN so callers can update any cached
   *  copies (e.g. the vault auto-save key) without re-prompting. */
  onPinSet: (newPin: string, warning?: PinWarning) => void;
  /** When true, an "Old PIN" field is shown and `change_pin` is called
   *  instead of `setup_pin` so the vault gets re-encrypted. */
  requireOldPin?: boolean;
  /** The app cannot be used without a PIN yet, so no way out is offered. */
  required?: boolean;
}

export function PinSetup({
  open,
  onOpenChange,
  onPinSet,
  requireOldPin = false,
  required = false,
}: PinSetupProps) {
  const { changeVaultPin } = useShred();
  const [oldPin, setOldPin] = useState("");
  const [pin, setPin] = useState("");
  const [confirmPin, setConfirmPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  // Reset state whenever the dialog closes so a stale error or partial
  // input never leaks into a fresh setup attempt.
  useEffect(() => {
    if (!open) {
      setOldPin("");
      setPin("");
      setConfirmPin("");
      setError(null);
      setSubmitting(false);
    }
  }, [open]);

  const digitsOnly = (value: string) => value.replace(/\D/g, "");

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);

    if (requireOldPin && oldPin.length < MIN_PIN_LEN) {
      setError(`Old PIN must be at least ${MIN_PIN_LEN} digits`);
      return;
    }
    if (pin.length < MIN_PIN_LEN || pin.length > MAX_PIN_LEN) {
      setError(`PIN must be between ${MIN_PIN_LEN} and ${MAX_PIN_LEN} digits`);
      return;
    }
    if (pin !== confirmPin) {
      setError("PINs do not match");
      return;
    }

    setSubmitting(true);
    try {
      let warning: PinWarning | undefined;
      if (requireOldPin) {
        const outcome = await changeVaultPin(oldPin, pin);
        warning = outcome.durability_warning ?? undefined;
      } else {
        warning =
          (await invoke<PinWarning | null>("setup_pin", { newPin: pin })) ??
          undefined;
      }
      onPinSet(pin, warning);
      onOpenChange(false);
    } catch (err) {
      setError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const canSubmit =
    pin.length >= MIN_PIN_LEN &&
    pin.length <= MAX_PIN_LEN &&
    confirmPin.length >= MIN_PIN_LEN &&
    (!requireOldPin || oldPin.length >= MIN_PIN_LEN) &&
    !submitting;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        // A running change cannot be cancelled.
        if (next || !submitting) onOpenChange(next);
      }}
    >
      <DialogContent showCloseButton={!required}>
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Lock size={16} className="text-accent" />
            {requireOldPin ? "Change PIN" : "Set PIN"}
          </DialogTitle>
          <DialogDescription>
            {requireOldPin
              ? "Enter your current PIN, then choose a new one."
              : `Choose a ${MIN_PIN_LEN} to ${MAX_PIN_LEN} digit PIN to open the app. Settings can also require it before each deletion.`}
          </DialogDescription>
        </DialogHeader>

        <form onSubmit={handleSubmit} className="flex flex-col gap-3">
          {requireOldPin && (
            <label className="flex flex-col gap-1">
              <span className="font-mono text-xs uppercase tracking-wider text-muted-foreground">
                Old PIN
              </span>
              <input
                type="password"
                inputMode="numeric"
                pattern="[0-9]*"
                autoComplete="off"
                value={oldPin}
                onChange={(e) => setOldPin(digitsOnly(e.target.value))}
                maxLength={MAX_PIN_LEN}
                disabled={submitting}
                autoFocus
                className="font-mono px-3 py-2 bg-surface border border-border focus:border-accent focus:outline-none disabled:opacity-50"
              />
            </label>
          )}
          <label className="flex flex-col gap-1">
            <span className="font-mono text-xs uppercase tracking-wider text-muted-foreground">
              {requireOldPin ? "NEW PIN" : "PIN"}
            </span>
            <input
              type="password"
              inputMode="numeric"
              pattern="[0-9]*"
              autoComplete="off"
              value={pin}
              onChange={(e) => setPin(digitsOnly(e.target.value))}
              maxLength={MAX_PIN_LEN}
              disabled={submitting}
              autoFocus={!requireOldPin}
              className="font-mono px-3 py-2 bg-surface border border-border focus:border-accent focus:outline-none disabled:opacity-50"
            />
          </label>

          <label className="flex flex-col gap-1">
            <span className="font-mono text-xs uppercase tracking-wider text-muted-foreground">
              {requireOldPin ? "CONFIRM NEW PIN" : "Confirm PIN"}
            </span>
            <input
              type="password"
              inputMode="numeric"
              pattern="[0-9]*"
              autoComplete="off"
              value={confirmPin}
              onChange={(e) => setConfirmPin(digitsOnly(e.target.value))}
              maxLength={MAX_PIN_LEN}
              disabled={submitting}
              className="font-mono px-3 py-2 bg-surface border border-border focus:border-accent focus:outline-none disabled:opacity-50"
            />
          </label>

          {error && (
            <p className="font-mono text-xs text-red-500 flex items-start gap-1.5">
              <WarningCircle size={14} className="flex-shrink-0 mt-0.5" />
              <span>{error}</span>
            </p>
          )}

          <p className="font-mono text-xs text-muted-foreground">
            Store your PIN safely. If you forget it, you can reset app protection
            from the unlock screen. This deletes the saved target list,
            but does not delete files from your computer or reset other app settings.
          </p>

          <DialogFooter>
            {!required && (
              <button
                type="button"
                onClick={() => onOpenChange(false)}
                disabled={submitting}
                className="px-4 py-2 font-mono text-xs uppercase tracking-wider border border-border text-foreground transition-colors hover:bg-elevated disabled:opacity-50"
              >
                Cancel
              </button>
            )}
            <button
              type="submit"
              disabled={!canSubmit}
              className="px-4 py-2 font-mono text-xs uppercase tracking-wider bg-accent text-background transition-colors hover:bg-accent/90 disabled:opacity-50"
            >
              {submitting ? "Saving..." : "Save PIN"}
            </button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
