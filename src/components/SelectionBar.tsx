import { useEffect, useState } from "react";

import type { RefreshProgress } from "../types";
import { TagAutocomplete } from "./TagField";
import { TagName } from "./TagName";

type Props = {
  count: number;
  /** Union of user tags across the selection; `all` is true when every world has it. */
  tags: { name: string; all: boolean }[];
  busy: boolean;
  progress: RefreshProgress | null;
  onAddTag: (tag: string) => void;
  onRemoveTag: (tag: string) => void;
  onRefresh: () => void;
  onCopyIds: () => void;
  onRemove: () => void;
  onClear: () => void;
};

export function SelectionBar({
  count,
  tags,
  busy,
  progress,
  onAddTag,
  onRemoveTag,
  onRefresh,
  onCopyIds,
  onRemove,
  onClear,
}: Props) {
  const [draft, setDraft] = useState("");
  const [confirmRemove, setConfirmRemove] = useState(false);

  // Arming "Remove" must not survive a change to what is selected, or the second
  // click would delete a different set than the one that was armed.
  useEffect(() => {
    setConfirmRemove(false);
  }, [count]);

  const noun = count === 1 ? "world" : "worlds";

  return (
    <div className="selection-bar" role="region" aria-label="Bulk actions">
      <span className="selection-count">
        {count} {noun}
      </span>

      <div className="selection-tags">
        {tags.map((tag) => (
          <span
            key={tag.name}
            className={tag.all ? "tag-pill on" : "tag-pill some"}
            title={tag.all ? undefined : "Only some of the selection has this tag"}
          >
            <TagName name={tag.name} />
            <button
              type="button"
              className="tag-pill-x"
              aria-label={`Remove ${tag.name} from the selection`}
              disabled={busy}
              onClick={() => onRemoveTag(tag.name)}
            >
              ×
            </button>
          </span>
        ))}
        <TagAutocomplete
          className="selection-tag-suggest"
          inputClassName="selection-tag-input"
          tags={tags.filter((tag) => tag.all).map((tag) => tag.name)}
          value={draft}
          onChange={setDraft}
          onAdd={onAddTag}
          placeholder="Add a tag to all"
          ariaLabel="Add a tag to all selected worlds"
          disabled={busy}
        />
      </div>

      <div className="selection-actions">
        {progress ? (
          <span className="selection-progress">
            {progress.index}/{progress.total}
          </span>
        ) : null}
        <button type="button" className="secondary" disabled={busy} onClick={onRefresh}>
          Refresh
        </button>
        <button type="button" className="secondary" disabled={busy} onClick={onCopyIds}>
          Copy IDs
        </button>
        <button
          type="button"
          className="danger"
          disabled={busy}
          onClick={() => {
            if (!confirmRemove) {
              setConfirmRemove(true);
              return;
            }
            onRemove();
          }}
        >
          {confirmRemove ? `Remove ${count}?` : "Remove"}
        </button>
        <button type="button" className="secondary" onClick={onClear}>
          Clear
        </button>
      </div>
    </div>
  );
}
