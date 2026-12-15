/** A card's block: decorative, so screen readers skip it. */
export function BlockIcon({ src }: { src: string }) {
  return (
    <img
      src={src}
      alt=""
      aria-hidden
      width={40}
      height={40}
      draggable={false}
      className="pointer-events-none shrink-0 select-none drop-shadow-[0_6px_10px_rgba(0,0,0,0.5)]"
    />
  );
}
