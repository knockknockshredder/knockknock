// src/sections/SettingsSection.tsx
import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ToggleSetting } from "@/components/settings/ToggleSetting";
import { PinSetup } from "@/components/settings/PinSetup";
import { PinVerify } from "@/components/settings/PinVerify";
import { useSettings } from "@/contexts/SettingsContext";
import { useShred } from "@/contexts/ShredContext";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogCancel,
  AlertDialogAction,
} from "@/components/ui/alert-dialog";
import { cn } from "@/lib/utils";
import type { LogObfuscation } from "@/types";
import {
  PIN_WARNING_COPY,
  SAVED_LIST_ERASE_FAILED_COPY,
} from "@/lib/vault-errors";
import type { EraseWarning } from "@/types";

const LOG_OBFUSCATION_MODES: ReadonlyArray<{
  value: LogObfuscation;
  label: string;
}> = [
  { value: "none", label: "Full Paths" },
  { value: "numbered", label: "Numbered" },
  { value: "partial_mask", label: "Partial Mask" },
];

export function SettingsSection() {
  const {
    autoClearLog,
    setAutoClearLog,
    logObfuscation,
    setLogObfuscation,
    protectSystemFiles,
    setProtectSystemFiles,
  } = useSettings();
  const { setVaultPin, addLogEntry } = useShred();
  const [pinEnabled, setPinEnabled] = useState(false);
  const [pinSet, setPinSet] = useState(false);
  const [pinSetupOpen, setPinSetupOpen] = useState(false);
  const [pinSetupFromToggle, setPinSetupFromToggle] = useState(false);
  const [pinVerifyOpen, setPinVerifyOpen] = useState(false);
  const [confirmDisableOpen, setConfirmDisableOpen] = useState(false);
  const [confirmProtectOffOpen, setConfirmProtectOffOpen] = useState(false);
  // Tracks which PIN-gated action follows a successful PinVerify, since
  // enabling and disabling both reuse the same dialog.
  const [pendingPinAction, setPendingPinAction] = useState<"enable" | "disable" | null>(null);

  useEffect(() => {
    invoke<boolean>("is_pin_enabled")
      .then(setPinEnabled)
      .catch((err) => addLogEntry("error", `Failed to read PIN status: ${err}`));
    invoke<boolean>("has_pin")
      .then(setPinSet)
      .catch((err) => addLogEntry("error", `Failed to read PIN presence: ${err}`));
  }, [addLogEntry]);

  return (
    <div className="flex flex-col gap-6">
      <h1 className="font-sans text-xl font-semibold">Settings</h1>

      <section>
        <h2 className="mb-2 font-mono text-xs uppercase tracking-wider text-muted-foreground">
          Log
        </h2>
        <ToggleSetting
          label="Auto-clear log"
          description="Clear the operation log after each deletion session"
          checked={autoClearLog}
          onCheckedChange={setAutoClearLog}
        />
      </section>

      <section>
        <h2 className="mb-2 font-mono text-xs uppercase tracking-wider text-muted-foreground">
          Protection
        </h2>
        <ToggleSetting
          label="Protect system files"
          description="Refuse system files, other users' files, drive roots, and your home folder"
          checked={protectSystemFiles}
          onCheckedChange={(enabled) => {
            if (enabled) {
              setProtectSystemFiles(true);
            } else {
              setConfirmProtectOffOpen(true);
            }
          }}
        />
        <AlertDialog
          open={confirmProtectOffOpen}
          onOpenChange={setConfirmProtectOffOpen}
        >
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Turn off system file protection?</AlertDialogTitle>
              <AlertDialogDescription>
                System files, other users' files, drive roots, and your home
                folder will no longer be protected.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction
                onClick={() => {
                  setConfirmProtectOffOpen(false);
                  setProtectSystemFiles(false);
                }}
              >
                Turn off
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </section>

      <section>
        <h2 className="mb-2 font-mono text-xs uppercase tracking-wider text-muted-foreground">
          PIN Protection
        </h2>
        <div className="flex flex-col gap-3">
          <ToggleSetting
            label="Enable PIN"
            description="Require PIN to open the app and start deletion"
            checked={pinEnabled}
            onCheckedChange={(enabled) => {
              if (enabled) {
                if (pinSet) {
                  // PIN already configured — verify it before flipping the gate
                  setPendingPinAction("enable");
                  setPinVerifyOpen(true);
                } else {
                  // No PIN configured yet — open setup; enable after success
                  setPinSetupFromToggle(true);
                  setPinSetupOpen(true);
                }
              } else {
                // Toggling OFF — confirm vault deletion first
                setConfirmDisableOpen(true);
              }
            }}
          />
          {pinSet && pinEnabled && (
            <button
              type="button"
              onClick={() => {
                setPinSetupFromToggle(false);
                setPinSetupOpen(true);
              }}
              className="px-4 py-2 text-sm font-mono border border-border hover:border-muted-foreground transition-colors"
            >
              Change PIN
            </button>
          )}
          {!pinEnabled && !pinSet && (
            <p className="font-mono text-xs text-muted-foreground">
              Note: when PIN protection is disabled, your target list is not saved
              between sessions.
            </p>
          )}
        </div>
        <PinSetup
          open={pinSetupOpen}
          onOpenChange={setPinSetupOpen}
          requireOldPin={pinSet}
          onPinSet={(newPin, warning) => {
            setPinSet(true);
            // Keep the cached vault PIN in sync with the new value so the
            // next auto-save re-encrypts under the new key. Without this
            // the auto-save would silently destroy the session.
            setVaultPin(newPin);
            if (warning) {
              addLogEntry("warning", PIN_WARNING_COPY[warning], { retain: true });
            }
            // Auto-enable ONLY when setup was triggered by toggling ON
            // with no PIN configured (first-time setup flow). The backend
            // requires the freshly-set PIN to authorize enabling.
            if (pinSetupFromToggle) {
              setPinSetupFromToggle(false);
              invoke<void>("set_pin_enabled", { currentPin: newPin, enabled: true })
                .then(() => setPinEnabled(true))
                .catch((err) => addLogEntry("error", `Failed to enable PIN: ${err}`));
            }
          }}
        />
        <PinVerify
          open={pinVerifyOpen}
          onOpenChange={(open) => {
            setPinVerifyOpen(open);
            if (!open) setPendingPinAction(null);
          }}
          onVerified={(pin) => {
            if (pendingPinAction === "disable") {
              invoke<EraseWarning | null>("disable_pin", { currentPin: pin })
                .then((eraseWarning) => {
                  if (eraseWarning) {
                    addLogEntry("warning", SAVED_LIST_ERASE_FAILED_COPY, {
                      retain: true,
                    });
                  }
                  setPinEnabled(false);
                  setPinSet(false);
                  // Backend just wiped the hash AND the on-disk vault.
                  // Clear the cached PIN so the auto-save effect won't
                  // silently recreate a vault under the now-deleted key —
                  // contradicting the "not saved between sessions" notice.
                  setVaultPin(null);
                })
                .catch((err) => addLogEntry("error", `Failed to disable PIN: ${err}`));
            } else if (pendingPinAction === "enable") {
              invoke<void>("set_pin_enabled", { currentPin: pin, enabled: true })
                .then(() => setPinEnabled(true))
                .catch((err) => addLogEntry("error", `Failed to enable PIN: ${err}`));
            }
            setPinVerifyOpen(false);
            setPendingPinAction(null);
          }}
          purpose={pendingPinAction === "disable" ? "disable_pin" : "set_pin_enabled"}
        />
        <AlertDialog open={confirmDisableOpen} onOpenChange={setConfirmDisableOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Disable PIN Protection?</AlertDialogTitle>
              <AlertDialogDescription>
                Disabling PIN protection will delete KnockKnock's saved target
                list and PIN configuration. KnockKnock cannot restore them
                afterward.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction
                onClick={() => {
                  setConfirmDisableOpen(false);
                  setPendingPinAction("disable");
                  setPinVerifyOpen(true);
                }}
              >
                Continue
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </section>

      <section>
        <h2 className="mb-2 font-mono text-xs uppercase tracking-wider text-muted-foreground">
          Log Path Display
        </h2>
        <div className="flex flex-col gap-2">
          <p className="text-xs text-muted-foreground">
            Control how file paths appear in the operation log
          </p>
          <div className="flex gap-2">
            {LOG_OBFUSCATION_MODES.map((mode) => (
              <button
                key={mode.value}
                type="button"
                onClick={() => setLogObfuscation(mode.value)}
                className={cn(
                  "px-3 py-1 text-xs font-mono border transition-colors",
                  logObfuscation === mode.value
                    ? "border-accent bg-accent/10 text-accent"
                    : "border-border hover:border-muted-foreground"
                )}
              >
                {mode.label}
              </button>
            ))}
          </div>
        </div>
      </section>

      <section className="mb-16">
        <h2 className="mb-2 font-mono text-xs uppercase tracking-wider text-muted-foreground">
          About
        </h2>
        <div className="border border-border bg-surface p-4">
          <p className="font-mono text-sm font-semibold text-foreground">
            KnockKnock
          </p>
          <p className="mt-1 text-xs text-muted-foreground">
            Open-source local data deletion utility for Windows, macOS, and
            Linux. Supports storage-aware deletion methods, write-check options,
            browser cleanup, and encrypted persistence of the selected target
            list.
          </p>
          <p className="mt-2 text-xs text-muted-foreground">
            Designed for legitimate privacy, security, and authorized
            data-disposal purposes. You are responsible for the targets you
            select and for complying with applicable law.
          </p>
        </div>
      </section>
    </div>
  );
}
