export function TagName({ name }: { name: string }) {
  const parts = name
    .split("/")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  const segments = parts.length > 0 ? parts : [name];
  if (segments.length === 1) {
    return <span className="tag-leaf">{segments[0]}</span>;
  }
  return (
    <span className="tag-segments">
      {segments.map((part, index) => {
        const leaf = index === segments.length - 1;
        return (
          <span key={`${index}-${part}`} className={leaf ? "tag-leaf" : "tag-ancestor"}>
            {part}
          </span>
        );
      })}
    </span>
  );
}
