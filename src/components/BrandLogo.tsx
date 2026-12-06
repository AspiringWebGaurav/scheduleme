interface BrandLogoProps {
  size?: number;
  inverted?: boolean;
  className?: string;
}

export function BrandLogo({ size = 20, inverted = false, className = '' }: BrandLogoProps) {
  const rim = inverted ? '#3F3F46' : '#D4D4D8';

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-label="ScheduleMe logo"
      className={`shrink-0 ${className}`}
    >
      <rect width="64" height="64" fill="#FFFFFF" />
      <rect x="0.75" y="0.75" width="62.5" height="62.5" stroke={rim} strokeWidth="1.5" />
      <path
        d="M21.64 16.63A20.16 20.16 0 1 0 42.36 16.63"
        stroke="#DC2626"
        strokeWidth="7.2"
        strokeLinecap="round"
      />
      <line
        x1="32"
        y1="10.24"
        x2="32"
        y2="30.72"
        stroke="#DC2626"
        strokeWidth="7.2"
        strokeLinecap="round"
      />
    </svg>
  );
}
