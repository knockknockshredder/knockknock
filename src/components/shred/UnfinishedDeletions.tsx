import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Warning } from "@phosphor-icons/react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { useShred } from "@/contexts/ShredContext";
import { UNFINISHED_REASON_COPY } from "@/lib/outcome-copy";
import type { UnfinishedRecordDto, UnfinishedReportDto } from "@/types";

/** Deletions that recovery could not finish. */
export function UnfinishedDeletions({ disabled }: { disabled: boolean }) {
  const { addLogEntry } = useShred();
  const [records, setRecords] = useState<UnfinishedRecordDto[]>([]);
  const [open, setOpen] = useState(false);
  const [discarding, setDiscarding] = useState<UnfinishedRecordDto | null>(
    null
  );

  useEffect(() => {
    invoke<UnfinishedReportDto>("unfinished_records")
      .then((report) => {
        setRecords(report?.records ?? []);
        if (report?.removed) {
          addLogEntry(
            "warning",
            `Leftover files removed after an interrupted deletion: ${report.removed}. They may be recoverable.`,
            { retain: true }
          );
        }
      })
      .catch((error) =>
        addLogEntry(
          "error",
          `Could not check for unfinished deletions: ${String(error)}`
        )
      );
  }, [addLogEntry]);

  const discard = async (id: string) => {
    setDiscarding(null);
    try {
      setRecords(
        await invoke<UnfinishedRecordDto[]>("discard_unfinished_record", { id })
      );
    } catch (error) {
      addLogEntry("error", `Could not discard the record: ${String(error)}`);
    }
  };

  if (records.length === 0) return null;

  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        <Warning size={14} weight="fill" aria-hidden="true" />
        Unfinished deletions: {records.length}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Unfinished deletions</DialogTitle>
          </DialogHeader>
          <ul className="flex max-h-60 flex-col gap-2 overflow-y-auto font-mono">
            {records.map((record) => (
              <li key={record.id} className="flex items-center gap-2">
                <div className="min-w-0 flex-1">
                  <p className="break-all">
                    {record.path ?? "Recovery journal"}
                  </p>
                  <p className="text-muted-foreground">
                    {UNFINISHED_REASON_COPY[record.reason]}
                  </p>
                </div>
                <Button
                  variant="outline"
                  disabled={disabled}
                  aria-label={`Discard ${record.path ?? "recovery journal"}`}
                  onClick={() => setDiscarding(record)}
                >
                  Discard
                </Button>
              </li>
            ))}
          </ul>
          <AlertDialog
            open={discarding !== null}
            onOpenChange={(next) => {
              if (!next) setDiscarding(null);
            }}
          >
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>
                  Discarding does not delete any file.
                </AlertDialogTitle>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>Cancel</AlertDialogCancel>
                <AlertDialogAction
                  onClick={() => discarding && void discard(discarding.id)}
                >
                  Discard record
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        </DialogContent>
      </Dialog>
    </>
  );
}
