import { useEffect, useId, useState, type KeyboardEvent } from "react";

import { tagsList } from "../api";
import { TagName } from "./TagName";

type Props = {
  tags: string[];
  busy?: boolean;
  onChange: (tags: string[]) => void;
  onActivate?: (tag: string, shift: boolean) => void;
};

export function TagField({ tags, busy = false, onChange, onActivate }: Props) {
  const listId = useId();
  const [draft, setDraft] = useState("");
  const [knownTags, setKnownTags] = useState<string[]>([]);
  const [suggestOpen, setSuggestOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const suggestions = suggestTags(knownTags, tags, draft);

  useEffect(() => {
    let cancelled = false;
    tagsList()
      .then((next) => {
        if (!cancelled) {
          setKnownTags(next);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setKnownTags([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [tags]);

  function addTag(name: string) {
    const next = name.trim();
    if (!next) {
      return;
    }
    if (!tags.some((tag) => tag.toLowerCase() === next.toLowerCase())) {
      onChange([...tags, next]);
    }
    setDraft("");
    setActiveIndex(-1);
    setSuggestOpen(false);
  }

  function onSuggestKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      if (!suggestOpen) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      setSuggestOpen(false);
      setActiveIndex(-1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      if (suggestOpen && activeIndex >= 0 && suggestions[activeIndex]) {
        addTag(suggestions[activeIndex]);
      } else {
        addTag(draft);
      }
      return;
    }
    if (!suggestOpen || suggestions.length === 0) {
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((current) => (current + 1) % suggestions.length);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((current) => (current <= 0 ? suggestions.length - 1 : current - 1));
    }
  }

  return (
    <div className="tag-field">
      {tags.length > 0 ? (
        <div className="tag-pills">
          {tags.map((tag) => (
            <span className="tag-pill removable" key={tag}>
              {onActivate ? (
                <button
                  type="button"
                  className="tag-pill-label"
                  aria-label={tag}
                  onClick={(event) => onActivate(tag, event.shiftKey)}
                >
                  <TagName name={tag} />
                </button>
              ) : (
                <span className="tag-pill-label">
                  <TagName name={tag} />
                </span>
              )}
              <button
                type="button"
                className="tag-pill-x"
                aria-label={`Remove ${tag}`}
                disabled={busy}
                onClick={() => onChange(tags.filter((item) => item !== tag))}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      ) : null}
      <div className="tag-add">
        <div className="tag-suggest">
          <input
            value={draft}
            placeholder="Add a tag"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={suggestOpen && suggestions.length > 0}
            aria-controls={listId}
            aria-activedescendant={activeIndex >= 0 ? `${listId}-${activeIndex}` : undefined}
            disabled={busy}
            onChange={(event) => {
              setDraft(event.target.value);
              setActiveIndex(-1);
              setSuggestOpen(true);
            }}
            onFocus={() => setSuggestOpen(true)}
            onBlur={() => setSuggestOpen(false)}
            onKeyDown={onSuggestKey}
          />
          {suggestOpen && suggestions.length > 0 ? (
            <ul className="tag-suggest-list" id={listId} role="listbox">
              {suggestions.map((tag, index) => (
                <li key={tag}>
                  <button
                    type="button"
                    id={`${listId}-${index}`}
                    role="option"
                    aria-selected={index === activeIndex}
                    className={index === activeIndex ? "active" : undefined}
                    onMouseDown={(event) => event.preventDefault()}
                    onMouseEnter={() => setActiveIndex(index)}
                    onClick={() => addTag(tag)}
                  >
                    <TagName name={tag} />
                  </button>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
        <button type="button" className="secondary" disabled={busy || draft.trim().length === 0} onClick={() => addTag(draft)}>
          Add tag
        </button>
      </div>
    </div>
  );
}

function suggestTags(known: string[], current: string[], draft: string): string[] {
  const needle = draft.trim().toLowerCase();
  const taken = new Set(current.map((tag) => tag.toLowerCase()));
  return known
    .filter((tag) => !taken.has(tag.toLowerCase()))
    .filter((tag) => !needle || tag.toLowerCase().includes(needle))
    .sort((left, right) => {
      const leftPrefix = needle && left.toLowerCase().startsWith(needle) ? 0 : 1;
      const rightPrefix = needle && right.toLowerCase().startsWith(needle) ? 0 : 1;
      return leftPrefix - rightPrefix || left.localeCompare(right);
    })
    .slice(0, 8);
}
