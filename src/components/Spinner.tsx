import { Loader2 } from 'lucide-react';

interface SpinnerProps {
  size?: number;
  className?: string;
}

export function Spinner({ size = 14, className = '' }: SpinnerProps) {
  return (
    <Loader2
      size={size}
      strokeWidth={2}
      aria-hidden="true"
      className={`animate-spin shrink-0 ${className}`}
    />
  );
}

interface GlobalLoaderProps {
  visible: boolean;
  label: string;
  darkMode: boolean;
}

export function GlobalLoader({ visible, label, darkMode }: GlobalLoaderProps) {
  if (!visible) {
    return <div aria-hidden="true" className="h-5" />;
  }

  return (
    <div
      role="status"
      aria-live="polite"
      data-testid="global-loader"
      className={`h-5 px-2 border inline-flex items-center gap-1.5 font-mono-tabular text-[10px] uppercase tracking-wider transition-opacity ${
        darkMode
          ? 'border-zinc-700 bg-zinc-900 text-zinc-200'
          : 'border-zinc-300 bg-zinc-50 text-zinc-700'
      }`}
    >
      <Spinner size={11} />
      <span>{label}</span>
    </div>
  );
}

