import { useEffect, useRef, useState } from "react";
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
export function UnfinishedDeletions({
  disabled,
  onEmptied,
}: {
  disabled: boolean;
  /** The last record is gone, and this button and dialog with it. */
  onEmptied?: () => void;
}) {
  const { addLogEntry } = useShred();
  const [records, setRecords] = useState<UnfinishedRecordDto[]>([]);
  const [open, setOpen] = useState(false);
  const [discarding, setDiscarding] = useState<UnfinishedRecordDto | null>(
    null
  );

  const listRef = useRef<HTMLUListElement>(null);
  // Where focus goes when the confirmation closes. It has to leave the row
  // before the row does, or the dialog takes the focus back for itself.
  const nextFocus = useRef<HTMLElement | null>(null);
  const emptied = useRef(false);

  useEffect(() => {
    if (!emptied.current || records.length > 0) return;
    emptied.current = false;
    onEmptied?.();
  }, [records, onEmptied]);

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
      const left = await invoke<UnfinishedRecordDto[]>(
        "discard_unfinished_record",
        { id }
      );
      emptied.current = left.length === 0;
      setRecords(left);
    } catch (error) {
      addLogEntry("error", `Could not discard the record: ${String(error)}`);
    }
  };

  const confirmDiscard = () => {
    if (!discarding) return;
    const buttons = listRef.current?.querySelectorAll("button");
    const row = records.indexOf(discarding);
    nextFocus.current = buttons?.[row + 1] ?? buttons?.[row - 1] ?? null;
    void discard(discarding.id);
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
          <ul
            ref={listRef}
            className="flex max-h-60 flex-col gap-2 overflow-y-auto font-mono"
          >
            {records.map((record) => (
              <li key={record.id} className="flex items-center gap-2">
                <div className="min-w-0 flex-1">
                  <p className="break-all">
                    {record.path ?? "Recovery journal"}
                  </p>
                  <p className="text-popover-foreground/70">
                    {UNFINISHED_REASON_COPY[record.reason]}
                  </p>
                </div>
                <Button
                  variant="outline"
                  disabled={disabled}
                  aria-label={`Discard ${record.path ?? "recovery journal"}`}
                  onClick={() => {
                    nextFocus.current = null;
                    setDiscarding(record);
                  }}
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
            <AlertDialogContent finalFocus={() => nextFocus.current ?? true}>
              <AlertDialogHeader>
                <AlertDialogTitle>
                  Discarding does not delete any file.
                </AlertDialogTitle>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>Cancel</AlertDialogCancel>
                <AlertDialogAction onClick={confirmDiscard}>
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
