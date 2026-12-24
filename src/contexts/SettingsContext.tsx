// src/contexts/SettingsContext.tsx
import {
  createContext,
  useContext,
  useState,
  useEffect,
  useCallback,
  useRef,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import type { LogObfuscation } from "@/types";

// Must match the Rust AppSettings struct fields exactly.
interface AppSettings {
  auto_clear_log: boolean;
  log_obfuscation: string;
  left_sidebar_width: number;
  right_sidebar_width: number;
  protect_system_files: boolean;
}

interface SettingsState {
  autoClearLog: boolean;
  setAutoClearLog: (v: boolean) => void;
  logObfuscation: LogObfuscation;
  setLogObfuscation: (v: LogObfuscation) => void;
  leftSidebarWidth: number;
  rightSidebarWidth: number;
  setLeftSidebarWidth: (v: number | ((prev: number) => number)) => void;
  setRightSidebarWidth: (v: number | ((prev: number) => number)) => void;
  protectSystemFiles: boolean;
  setProtectSystemFiles: (v: boolean) => void;
  flushSettings: () => Promise<void>;
}

const SettingsContext = createContext<SettingsState | null>(null);

function clampSidebarWidth(value: number): number {
  return Math.max(20.0, Math.min(33.33, value));
}

function isValidLogObfuscation(v: string): v is LogObfuscation {
  return v === "none" || v === "numbered" || v === "partial_mask";
}

export function SettingsProvider({ children }: { children: ReactNode }) {
  const [loaded, setLoaded] = useState(false);
  const [autoClearLog, setAutoClearLogState] = useState(false);
  const [logObfuscation, setLogObfuscationState] =
    useState<LogObfuscation>("none");
  const [leftSidebarWidth, setLeftSidebarWidthState] = useState(33.33);
  const [rightSidebarWidth, setRightSidebarWidthState] = useState(33.33);
  const [protectSystemFiles, setProtectSystemFilesState] = useState(true);

  // Refs mirror state so debounced save can read freshest values
  // without closure-staleness when many events fire rapidly
  // (e.g. sidebar drag at 60Hz).
  const stateRef = useRef({
    autoClearLog,
    logObfuscation,
    leftSidebarWidth,
    rightSidebarWidth,
    protectSystemFiles,
  });
  stateRef.current = {
    autoClearLog,
    logObfuscation,
    leftSidebarWidth,
    rightSidebarWidth,
    protectSystemFiles,
  };

  // Debounce save — collapse rapid events (sidebar drag) into one IPC.
  const saveTimerRef = useRef<number | null>(null);
  const saveInFlightRef = useRef<Promise<void> | null>(null);
  const saveChainRef = useRef<Promise<void>>(Promise.resolve());
  const revisionRef = useRef(0);
  const savedRevisionRef = useRef(0);

  const performSave = useCallback((): Promise<void> => {
    const revision = revisionRef.current;
    const settings: AppSettings = {
      auto_clear_log: stateRef.current.autoClearLog,
      log_obfuscation: stateRef.current.logObfuscation,
      left_sidebar_width: stateRef.current.leftSidebarWidth,
      right_sidebar_width: stateRef.current.rightSidebarWidth,
      protect_system_files: stateRef.current.protectSystemFiles,
    };
    const save = saveChainRef.current
      .then(() => invoke<void>("save_settings", { settings }))
      .then(() => {
        savedRevisionRef.current = Math.max(savedRevisionRef.current, revision);
      });
    saveChainRef.current = save.then(
      () => undefined,
      () => undefined,
    );
    saveInFlightRef.current = save;
    const clearInFlight = () => {
      if (saveInFlightRef.current === save) saveInFlightRef.current = null;
    };
    save.then(clearInFlight, clearInFlight);
    return save;
  }, []);

  const scheduleSave = useCallback(() => {
    if (!loaded) return;
    revisionRef.current += 1;
    if (saveTimerRef.current !== null) {
      clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      saveTimerRef.current = null;
      void performSave().catch((e) => {
        console.error("[KnockKnock] Failed to save settings:", e);
      });
    }, 250);
  }, [loaded, performSave]);

  const flushSettings = useCallback(async () => {
    for (;;) {
      if (saveTimerRef.current !== null) {
        clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
      if (saveInFlightRef.current !== null) {
        await saveInFlightRef.current;
        continue;
      }
      if (savedRevisionRef.current < revisionRef.current) {
        await performSave();
        continue;
      }
      return;
    }
  }, [performSave]);

  // Load settings from Rust on mount
  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((s) => {
        setAutoClearLogState(s.auto_clear_log);
        setLogObfuscationState(
          isValidLogObfuscation(s.log_obfuscation)
            ? s.log_obfuscation
            : "none",
        );
        setLeftSidebarWidthState(clampSidebarWidth(s.left_sidebar_width));
        setRightSidebarWidthState(clampSidebarWidth(s.right_sidebar_width));
        setProtectSystemFilesState(s.protect_system_files !== false);
        setLoaded(true);
      })
      .catch((e) => {
        console.error("[KnockKnock] Failed to load settings:", e);
        setLoaded(true); // proceed with defaults
      });
  }, []);

  // Flush pending save on unmount so close-while-debouncing persists
  useEffect(() => {
    return () => {
      if (saveTimerRef.current !== null) {
        clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
        // Synchronous-style IPC at unmount — async fire-and-forget.
        void performSave().catch((e) => {
          console.error("[KnockKnock] Failed to flush settings on close:", e);
        });
      }
    };
  }, [performSave]);

  const setAutoClearLog = useCallback(
    (v: boolean) => {
      stateRef.current = { ...stateRef.current, autoClearLog: v };
      setAutoClearLogState(v);
      scheduleSave();
    },
    [scheduleSave],
  );

  const setLogObfuscation = useCallback(
    (v: LogObfuscation) => {
      stateRef.current = { ...stateRef.current, logObfuscation: v };
      setLogObfuscationState(v);
      scheduleSave();
    },
    [scheduleSave],
  );

  const setLeftSidebarWidth = useCallback(
    (v: number | ((prev: number) => number)) => {
      const next = clampSidebarWidth(
        typeof v === "function" ? v(stateRef.current.leftSidebarWidth) : v,
      );
      stateRef.current = { ...stateRef.current, leftSidebarWidth: next };
      setLeftSidebarWidthState(next);
      scheduleSave();
    },
    [scheduleSave],
  );

  const setRightSidebarWidth = useCallback(
    (v: number | ((prev: number) => number)) => {
      const next = clampSidebarWidth(
        typeof v === "function" ? v(stateRef.current.rightSidebarWidth) : v,
      );
      stateRef.current = { ...stateRef.current, rightSidebarWidth: next };
      setRightSidebarWidthState(next);
      scheduleSave();
    },
    [scheduleSave],
  );

  const setProtectSystemFiles = useCallback(
    (v: boolean) => {
      stateRef.current = { ...stateRef.current, protectSystemFiles: v };
      setProtectSystemFilesState(v);
      scheduleSave();
    },
    [scheduleSave],
  );

  return (
    <SettingsContext.Provider
      value={{
        autoClearLog,
        setAutoClearLog,
        logObfuscation,
        setLogObfuscation,
        leftSidebarWidth,
        rightSidebarWidth,
        setLeftSidebarWidth,
        setRightSidebarWidth,
        protectSystemFiles,
        setProtectSystemFiles,
        flushSettings,
      }}
    >
      {children}
    </SettingsContext.Provider>
  );
}

export function useSettings() {
  const ctx = useContext(SettingsContext);
  if (!ctx)
    throw new Error("useSettings must be used within SettingsProvider");
  return ctx;
}
