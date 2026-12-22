export function WorldLaunchButton({ gallery, title, onLaunch }: {
  gallery?: boolean;
  title: string;
  onLaunch: () => void;
}) {
  return (
    <button
      type="button"
      className={gallery ? "card-launch" : undefined}
      aria-label={gallery ? `Open ${title} in-game` : undefined}
      onClick={(event) => {
        event.stopPropagation();
        onLaunch();
      }}
    >
      {gallery ? (
        <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
          <path
            fill="currentColor"
            d="M14 4h6v6h-2V7.4l-7.3 7.3-1.4-1.4L16.6 6H14V4zM6 6h5v2H8v8h8v-3h2v5H6V6z"
          />
        </svg>
      ) : "Open In-Game"}
    </button>
  );
}
