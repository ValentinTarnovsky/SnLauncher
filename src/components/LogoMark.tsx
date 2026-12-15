/** The SnDevelopment `</>` mark, flat, as SnAgentsOS draws it in its title bar. */
export function LogoMark({ size = 22 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 32 32"
      fill="none"
      aria-hidden
      className="pointer-events-none shrink-0"
    >
      <defs>
        <linearGradient id="snLogoGrad" x1="2" y1="2" x2="30" y2="30" gradientUnits="userSpaceOnUse">
          <stop stopColor="#6366F1" />
          <stop offset="0.55" stopColor="#8B5CF6" />
          <stop offset="1" stopColor="#60A5FA" />
        </linearGradient>
      </defs>
      <g stroke="url(#snLogoGrad)" strokeWidth="5.5" strokeLinecap="round" strokeLinejoin="round" fill="none">
        <polyline points="11.5,6.5 4.5,16 11.5,25.5" />
        <polyline points="20.5,6.5 27.5,16 20.5,25.5" />
        <line x1="19.5" y1="5" x2="12.5" y2="27" strokeWidth="4.2" />
      </g>
    </svg>
  );
}
