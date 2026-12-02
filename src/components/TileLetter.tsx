/** The letter a picture shows before its tile arrives, or after the tile gives up. */
export function TileLetter({
  letter,
  failed,
  fill = false,
  className = "",
}: {
  letter: string;
  failed: boolean;
  fill?: boolean;
  className?: string;
}) {
  const extra = className ? ` ${className}` : "";
  return (
    <span
      aria-hidden="true"
      className={`thumb placeholder ${failed ? "failed" : "waiting"}${fill ? " fill" : ""}${extra}`}
    >
      {letter}
    </span>
  );
}
