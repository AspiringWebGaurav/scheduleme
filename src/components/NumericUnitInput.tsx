import { useCallback, useEffect, useRef, type ChangeEvent, type FocusEvent, type KeyboardEvent, type MouseEvent } from 'react';
import { ChevronDown, ChevronUp } from 'lucide-react';

interface NumericUnitInputProps {
  value: string;
  onChange: (next: string) => void;
  unit: string;
  ariaLabel: string;
  min: number;
  max: number;
  fallback?: number;
  darkMode: boolean;
  stepLarge?: number;
  disabled?: boolean;
  className?: string;
}

export function sanitizeTypedDigits(raw: string, max: number): string {
  if (raw === '') return '';
  const digits = raw.replace(/\D+/g, '');
  if (digits === '') return '';
  const parsed = Number.parseInt(digits, 10);
  if (!Number.isFinite(parsed)) return '';
  return String(Math.min(max, Math.max(0, parsed)));
}

export function commitNumericValue(
  raw: string,
  min: number,
  max: number,
  fallback: number
): string {
  const digits = raw.replace(/\D+/g, '');
  if (digits === '') {
    return String(Math.min(max, Math.max(min, fallback)));
  }
  const parsed = Number.parseInt(digits, 10);
  if (!Number.isFinite(parsed)) {
    return String(Math.min(max, Math.max(min, fallback)));
  }
  return String(Math.min(max, Math.max(min, parsed)));
}

export function stepNumericValue(
  raw: string,
  delta: number,
  min: number,
  max: number,
  fallback: number
): string {
  const current = Number.parseInt(commitNumericValue(raw, min, max, fallback), 10);
  const next = Math.min(max, Math.max(min, current + delta));
  return String(next);
}

/**
 * Controlled integer unit field with zero native <input type="number"> spin glitches:
 * - Layer 1: Keyboard guard blocks non-digit characters & handles bounded ArrowUp/Down/PageUp/Down cleanly.
 * - Layer 2: Change sanitizer strips pasted/IME junk & avoids leading-zero sticking while typing.
 * - Layer 3: Hold-safe ▲/▼ stepper buttons preserve input focus (no blur loop) & stop cleanly on unmount/release.
 * - Layer 4: Blur fallback recovers empty/corrupt strings back to valid [min, max] defaults.
 */
export function NumericUnitInput({
  value,
  onChange,
  unit,
  ariaLabel,
  min,
  max,
  fallback = min,
  darkMode,
  stepLarge = 10,
  disabled = false,
  className = '',
}: NumericUnitInputProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const latestValueRef = useRef(value);
  const selectOnMouseUpRef = useRef(false);
  const pointerStepUsedRef = useRef(false);
  const holdTimeoutRef = useRef<number | null>(null);
  const repeatIntervalRef = useRef<number | null>(null);

  latestValueRef.current = value;

  const stopRepeat = useCallback(() => {
    if (holdTimeoutRef.current !== null) {
      window.clearTimeout(holdTimeoutRef.current);
      holdTimeoutRef.current = null;
    }
    if (repeatIntervalRef.current !== null) {
      window.clearInterval(repeatIntervalRef.current);
      repeatIntervalRef.current = null;
    }
  }, []);

  useEffect(() => {
    window.addEventListener('pointerup', stopRepeat);
    window.addEventListener('pointercancel', stopRepeat);
    window.addEventListener('blur', stopRepeat);
    return () => {
      stopRepeat();
      window.removeEventListener('pointerup', stopRepeat);
      window.removeEventListener('pointercancel', stopRepeat);
      window.removeEventListener('blur', stopRepeat);
    };
  }, [stopRepeat]);

  useEffect(() => {
    if (disabled) {
      stopRepeat();
    }
  }, [disabled, stopRepeat]);

  const applyStep = useCallback(
    (delta: number) => {
      if (disabled) return false;
      const cur = latestValueRef.current;
      const next = stepNumericValue(cur, delta, min, max, fallback);
      if (next !== cur) {
        latestValueRef.current = next;
        onChange(next);
        return true;
      }
      return false;
    },
    [disabled, min, max, fallback, onChange]
  );

  function startHoldStep(delta: number) {
    stopRepeat();
    if (!applyStep(delta)) return;

    holdTimeoutRef.current = window.setTimeout(() => {
      repeatIntervalRef.current = window.setInterval(() => {
        if (!applyStep(delta)) {
          stopRepeat();
        }
      }, 85);
    }, 380);
  }

  function handleChange(e: ChangeEvent<HTMLInputElement>) {
    if (disabled) return;
    const cleaned = sanitizeTypedDigits(e.target.value, max);
    latestValueRef.current = cleaned;
    onChange(cleaned);
  }

  function handleKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (disabled) return;
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      applyStep(e.shiftKey ? stepLarge : 1);
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      applyStep(-(e.shiftKey ? stepLarge : 1));
      return;
    }
    if (e.key === 'PageUp') {
      e.preventDefault();
      applyStep(stepLarge);
      return;
    }
    if (e.key === 'PageDown') {
      e.preventDefault();
      applyStep(-stepLarge);
      return;
    }

    // Block non-digit single characters cleanly (prevents e, +, -, . DOM corruption)
    if (!e.ctrlKey && !e.metaKey && !e.altKey && e.key.length === 1 && !/^\d$/.test(e.key)) {
      e.preventDefault();
    }
  }

  function handleInputMouseDown(e: MouseEvent<HTMLInputElement>) {
    selectOnMouseUpRef.current = document.activeElement !== e.currentTarget;
  }

  function handleFocus(e: FocusEvent<HTMLInputElement>) {
    const el = e.currentTarget;
    window.requestAnimationFrame(() => {
      if (document.activeElement === el) {
        el.select();
      }
    });
  }

  function handleMouseUp(e: MouseEvent<HTMLInputElement>) {
    if (selectOnMouseUpRef.current) {
      selectOnMouseUpRef.current = false;
      e.preventDefault();
    }
  }

  function handleBlur() {
    selectOnMouseUpRef.current = false;
    stopRepeat();
    const committed = commitNumericValue(latestValueRef.current, min, max, fallback);
    if (committed !== latestValueRef.current) {
      latestValueRef.current = committed;
      onChange(committed);
    }
  }

  const numericNow = Number.parseInt(commitNumericValue(value, min, max, fallback), 10);
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const stepBtnClass = darkMode
    ? 'text-zinc-500 hover:text-zinc-100 hover:bg-zinc-800 active:bg-zinc-700'
    : 'text-zinc-400 hover:text-zinc-900 hover:bg-zinc-100 active:bg-zinc-200';

  return (
    <div
      className={`flex items-center border pl-2.5 pr-1 py-1 gap-1.5 ${
        darkMode
          ? 'border-zinc-700 bg-zinc-950 focus-within:border-zinc-400'
          : 'border-zinc-300 bg-white focus-within:border-zinc-900'
      } ${className}`}
    >
      <input
        ref={inputRef}
        type="text"
        inputMode="numeric"
        pattern="[0-9]*"
        autoComplete="off"
        spellCheck={false}
        role="spinbutton"
        aria-label={ariaLabel}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={numericNow}
        disabled={disabled}
        value={value}
        onChange={handleChange}
        onKeyDown={handleKeyDown}
        onMouseDown={handleInputMouseDown}
        onFocus={handleFocus}
        onMouseUp={handleMouseUp}
        onBlur={handleBlur}
        className={`w-full min-w-0 bg-transparent outline-none font-mono-tabular text-[13px] ${
          darkMode
            ? 'text-zinc-100 caret-zinc-100 selection:bg-zinc-700 selection:text-white'
            : 'text-zinc-900 caret-zinc-900 selection:bg-zinc-200 selection:text-zinc-950'
        }`}
      />
      <span className={`font-mono-tabular text-[10px] shrink-0 select-none ${mutedText}`}>
        {unit}
      </span>
      <div
        data-testid={`numeric-stepper-${ariaLabel.toLowerCase().replace(/\s+/g, '-')}`}
        className={`flex flex-col shrink-0 border-l pl-0.5 ${
          darkMode ? 'border-zinc-800' : 'border-zinc-200'
        }`}
      >
        <button
          type="button"
          tabIndex={-1}
          aria-label={`Increase ${ariaLabel}`}
          disabled={disabled}
          onMouseDown={(e) => e.preventDefault()}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            pointerStepUsedRef.current = true;
            startHoldStep(1);
          }}
          onClick={() => {
            if (pointerStepUsedRef.current) {
              pointerStepUsedRef.current = false;
              return;
            }
            applyStep(1);
          }}
          onPointerUp={stopRepeat}
          onPointerCancel={stopRepeat}
          onPointerLeave={stopRepeat}
          className={`p-0.5 leading-none cursor-pointer disabled:opacity-40 ${stepBtnClass}`}
        >
          <ChevronUp className="w-2.5 h-2.5" strokeWidth={2.2} />
        </button>
        <button
          type="button"
          tabIndex={-1}
          aria-label={`Decrease ${ariaLabel}`}
          disabled={disabled}
          onMouseDown={(e) => e.preventDefault()}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            pointerStepUsedRef.current = true;
            startHoldStep(-1);
          }}
          onClick={() => {
            if (pointerStepUsedRef.current) {
              pointerStepUsedRef.current = false;
              return;
            }
            applyStep(-1);
          }}
          onPointerUp={stopRepeat}
          onPointerCancel={stopRepeat}
          onPointerLeave={stopRepeat}
          className={`p-0.5 leading-none cursor-pointer disabled:opacity-40 ${stepBtnClass}`}
        >
          <ChevronDown className="w-2.5 h-2.5" strokeWidth={2.2} />
        </button>
      </div>
    </div>
  );
}
