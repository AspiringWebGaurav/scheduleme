import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';

const HoverTipsContext = createContext<boolean>(false);

export function HoverTipProvider({
  enabled,
  children,
}: {
  enabled: boolean;
  children: ReactNode;
}) {
  return <HoverTipsContext.Provider value={enabled}>{children}</HoverTipsContext.Provider>;
}

interface HoverTipProps {
  tip: string;
  children: ReactNode;
  darkMode?: boolean;
  align?: 'left' | 'right' | 'center';
  side?: 'top' | 'bottom';
  block?: boolean;
  className?: string;
}

interface TipPosition {
  top: number;
  left: number;
  positioned: boolean;
}

export function HoverTip({
  tip,
  children,
  darkMode = false,
  align = 'center',
  side = 'top',
  block = false,
  className = '',
}: HoverTipProps) {
  const tipsEnabled = useContext(HoverTipsContext);
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<TipPosition>({ top: 0, left: 0, positioned: false });
  const triggerRef = useRef<HTMLDivElement | null>(null);
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const pointerSuppressedRef = useRef(false);

  const updatePosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    const tipEl = tooltipRef.current;
    if (!triggerEl || !tipEl) return;

    const tr = triggerEl.getBoundingClientRect();
    const tp = tipEl.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const margin = 8;
    const gap = 6;

    let top = tr.top - gap - tp.height;
    if (side === 'top') {
      if (top < margin && tr.bottom + gap + tp.height <= vh - margin) {
        top = tr.bottom + gap;
      }
    } else {
      top = tr.bottom + gap;
      if (top + tp.height > vh - margin && tr.top - gap - tp.height >= margin) {
        top = tr.top - gap - tp.height;
      }
    }
    top = Math.min(Math.max(margin, top), Math.max(margin, vh - margin - tp.height));

    let left: number;
    if (align === 'right') {
      left = tr.right - tp.width;
    } else if (align === 'left') {
      left = tr.left;
    } else {
      left = tr.left + (tr.width - tp.width) / 2;
    }
    left = Math.min(Math.max(margin, left), Math.max(margin, vw - margin - tp.width));

    setPos({ top, left, positioned: true });
  }, [align, side]);

  useLayoutEffect(() => {
    if (!open) {
      setPos((prev) => (prev.positioned ? { top: 0, left: 0, positioned: false } : prev));
      return;
    }
    updatePosition();
    window.addEventListener('scroll', updatePosition, true);
    window.addEventListener('resize', updatePosition);
    return () => {
      window.removeEventListener('scroll', updatePosition, true);
      window.removeEventListener('resize', updatePosition);
    };
  }, [open, tip, updatePosition]);

  useEffect(() => {
    if (!tipsEnabled) {
      clearTimer();
      setOpen(false);
    }
  }, [tipsEnabled]);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  function clearTimer() {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }

  function showWithDelay() {
    if (!tipsEnabled) return;
    pointerSuppressedRef.current = false;
    clearTimer();
    timerRef.current = window.setTimeout(() => setOpen(true), 160);
  }

  function hideNow() {
    clearTimer();
    setOpen(false);
  }

  function handlePointerDown() {
    // Suppress focus-triggered tooltip blink when user clicks with the mouse
    pointerSuppressedRef.current = true;
    hideNow();
  }

  function handleMouseLeave() {
    pointerSuppressedRef.current = false;
    hideNow();
  }

  function handleFocus(e: FocusEvent<HTMLDivElement>) {
    if (!tipsEnabled || pointerSuppressedRef.current) return;
    if (e.target instanceof HTMLElement && !e.target.matches(':focus-visible')) {
      return;
    }
    setOpen(true);
  }

  function handleBlur() {
    pointerSuppressedRef.current = false;
    hideNow();
  }

  const tooltipNode =
    tipsEnabled && open && typeof document !== 'undefined'
      ? createPortal(
          <div
            ref={tooltipRef}
            role="tooltip"
            style={{
              top: `${pos.top}px`,
              left: `${pos.left}px`,
              visibility: pos.positioned ? 'visible' : 'hidden',
            }}
            className={`pointer-events-none fixed z-[9999] w-max max-w-[220px] px-2.5 py-1.5 border text-[11px] leading-snug font-sans font-normal normal-case tracking-normal text-left shadow-sm ${
              darkMode
                ? 'bg-zinc-100 text-zinc-950 border-zinc-300'
                : 'bg-zinc-950 text-white border-zinc-800'
            }`}
          >
            {tip}
          </div>,
          document.body
        )
      : null;

  return (
    <div
      ref={triggerRef}
      className={`relative ${block ? 'w-full' : 'inline-flex'} ${className}`}
      onMouseEnter={showWithDelay}
      onMouseLeave={handleMouseLeave}
      onMouseDown={handlePointerDown}
      onFocus={handleFocus}
      onBlur={handleBlur}
    >
      {children}
      {tooltipNode}
    </div>
  );
}
