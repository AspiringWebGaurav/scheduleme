import { useEffect, useState } from 'react';
import type { AppSettings } from '../types';
import { HoverTip } from './HoverTip';

interface SettingsViewProps {
  settings: AppSettings;
  autostartRegistered: boolean;
  darkMode: boolean;
  onUpdateSettings: (next: AppSettings) => Promise<void>;
  onWipeAllData: () => Promise<void>;
  onUninstall: () => Promise<void>;
}

export function SettingsView({
  settings,
  autostartRegistered,
  darkMode,
  onUpdateSettings,
  onWipeAllData,
  onUninstall,
}: SettingsViewProps) {
  const [confirmWipe, setConfirmWipe] = useState(false);
  const [uninstalling, setUninstalling] = useState(false);
  const [uninstallError, setUninstallError] = useState<string | null>(null);

  useEffect(() => {
    if (!confirmWipe) return;
    const t = window.setTimeout(() => setConfirmWipe(false), 3500);
    return () => window.clearTimeout(t);
  }, [confirmWipe]);

  const cardBorder = darkMode ? 'border-zinc-800' : 'border-zinc-200';
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const actionSize =
    'w-[148px] h-8 inline-flex items-center justify-center font-mono-tabular text-[11px] uppercase tracking-wider border whitespace-nowrap shrink-0 cursor-pointer';

  async function handleUninstallClick() {
    if (uninstalling) return;
    setUninstallError(null);
    setUninstalling(true);
    try {
      await onUninstall();
    } catch (err) {
      setUninstallError(typeof err === 'string' ? err : 'Uninstaller could not be launched.');
      setUninstalling(false);
    }
  }

  return (
    <div>
      <div className="mb-4">
        <div className={`font-mono-tabular text-[11px] uppercase tracking-[0.08em] ${mutedText}`}>
          PREFERENCES
        </div>
        <h1 className="text-[26px] font-bold tracking-tight leading-tight mt-0.5">Settings.</h1>
      </div>

      <div
        className={`border p-3 mb-4 text-[12px] leading-relaxed ${
          darkMode
            ? 'bg-violet-950/30 border-violet-900/60 text-violet-200'
            : 'bg-[#F8F7FF] border-[#E9D5FF] text-zinc-700'
        }`}
      >
        <div className="font-semibold text-[13px] mb-0.5">Local data stays safe across reinstalls</div>
        Finished timers clear from memory right away. History and saved times stay on your PC
        unless you wipe data below or delete app data on uninstall.
      </div>

      <div
        className={`border divide-y ${cardBorder} ${
          darkMode ? 'divide-zinc-800' : 'divide-zinc-200'
        }`}
      >
        <div className="px-4 py-3 flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold">Start with Windows</div>
            <div className={`text-[12px] ${mutedText}`}>
              Opens quietly in tray when Windows starts ({autostartRegistered ? 'Ready' : 'Off'}).
            </div>
          </div>
          <HoverTip
            tip="Turn automatic startup with Windows on or off."
            darkMode={darkMode}
            side="top"
            align="right"
            className="shrink-0"
          >
            <button
              type="button"
              onClick={() =>
                void onUpdateSettings({
                  ...settings,
                  autostart_enabled: !settings.autostart_enabled,
                })
              }
              className={`${actionSize} ${
                settings.autostart_enabled
                  ? darkMode
                    ? 'bg-white text-zinc-950 border-white'
                    : 'bg-black text-white border-black'
                  : darkMode
                    ? 'border-zinc-700 text-zinc-300'
                    : 'border-zinc-300 text-zinc-700'
              }`}
            >
              {settings.autostart_enabled ? 'ON' : 'OFF'}
            </button>
          </HoverTip>
        </div>

        <div className="px-4 py-3 flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold">Warning popup timing</div>
            <div className={`text-[12px] ${mutedText}`}>
              How early the stop alert opens before turn-off.
            </div>
          </div>
          <div
            className={`w-[148px] h-8 grid grid-cols-4 shrink-0 border ${
              darkMode ? 'border-zinc-700' : 'border-zinc-300'
            }`}
          >
            {[15, 30, 45, 60].map((sec) => {
              const active = settings.warning_seconds === sec;
              return (
                <HoverTip
                  key={sec}
                  tip={`Show the stop warning popup ${sec} seconds before shutdown.`}
                  darkMode={darkMode}
                  side="top"
                  align="right"
                  block
                  className="h-full"
                >
                  <button
                    type="button"
                    onClick={() =>
                      void onUpdateSettings({
                        ...settings,
                        warning_seconds: sec,
                      })
                    }
                    className={`w-full h-full flex items-center justify-center font-mono-tabular text-[11px] cursor-pointer ${
                      active
                        ? darkMode
                          ? 'bg-white text-zinc-950 font-semibold'
                          : 'bg-black text-white font-semibold'
                        : mutedText
                    }`}
                  >
                    {sec}s
                  </button>
                </HoverTip>
              );
            })}
          </div>
        </div>

        <div className="px-4 py-3 flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold">Hover hints</div>
            <div className={`text-[12px] ${mutedText}`}>
              Show quick info boxes when you hover over buttons.
            </div>
          </div>
          <HoverTip
            tip="Turn button hover hints on or off."
            darkMode={darkMode}
            side="top"
            align="right"
            className="shrink-0"
          >
            <button
              type="button"
              data-testid="toggle-hover-tips"
              onClick={() =>
                void onUpdateSettings({
                  ...settings,
                  show_hover_tips: !settings.show_hover_tips,
                })
              }
              className={`${actionSize} ${
                settings.show_hover_tips
                  ? darkMode
                    ? 'bg-white text-zinc-950 border-white'
                    : 'bg-black text-white border-black'
                  : darkMode
                    ? 'border-zinc-700 text-zinc-300'
                    : 'border-zinc-300 text-zinc-700'
              }`}
            >
              {settings.show_hover_tips ? 'ON' : 'OFF'}
            </button>
          </HoverTip>
        </div>

        <div className="px-4 py-3 flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold">Wipe all local data</div>
            <div className={`text-[12px] ${mutedText}`}>
              Clears saved history, quick times, and settings.
            </div>
          </div>
          <HoverTip
            tip={
              confirmWipe
                ? 'Click again now to erase all saved history, presets, and settings.'
                : 'Erase all saved history, custom presets, and settings on this PC.'
            }
            darkMode={darkMode}
            side="top"
            align="right"
            className="shrink-0"
          >
            <button
              type="button"
              onClick={() => {
                if (!confirmWipe) {
                  setConfirmWipe(true);
                  return;
                }
                setConfirmWipe(false);
                void onWipeAllData();
              }}
              className={`${actionSize} ${
                confirmWipe
                  ? 'bg-red-600 border-red-600 text-white'
                  : darkMode
                    ? 'border-zinc-700 text-zinc-300 hover:border-red-500 hover:text-red-400'
                    : 'border-zinc-300 text-zinc-700 hover:border-red-600 hover:text-red-600'
              }`}
            >
              {confirmWipe ? 'CONFIRM WIPE' : 'WIPE ALL DATA'}
            </button>
          </HoverTip>
        </div>

        <div className="px-4 py-3 flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold">Uninstall ScheduleMe</div>
            <div className={`text-[12px] ${mutedText}`}>
              Opens the Windows uninstaller UI immediately.
            </div>
          </div>
          <HoverTip
            tip="Close ScheduleMe and open the uninstall window right away."
            darkMode={darkMode}
            side="top"
            align="right"
            className="shrink-0"
          >
            <button
              type="button"
              disabled={uninstalling}
              onClick={() => void handleUninstallClick()}
              className={`${actionSize} ${
                darkMode
                  ? 'border-zinc-700 text-zinc-300 hover:border-red-500 hover:text-red-400'
                  : 'border-zinc-300 text-zinc-700 hover:border-red-600 hover:text-red-600'
              }`}
            >
              {uninstalling ? 'OPENING...' : 'UNINSTALL'}
            </button>
          </HoverTip>
        </div>
      </div>

      {uninstallError && (
        <div
          className={`mt-3 border px-3 py-2 text-[12px] ${
            darkMode
              ? 'border-red-900/60 bg-red-950/30 text-red-300'
              : 'border-red-200 bg-red-50 text-red-700'
          }`}
        >
          {uninstallError}
        </div>
      )}
    </div>
  );
}
