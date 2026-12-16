import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import { tagsList } from "../api";
import { appliedCount, TAG_CATEGORIES } from "../tagPalette";
import { TagName } from "./TagName";
import { TagPaletteDialog } from "./TagPaletteDialog";

type Props = {
  tags: string[];
  busy?: boolean;
  onChange: (tags: string[]) => void;
  onActivate?: (tag: string, extend: boolean) => void;
};

export function TagField({ tags, busy = false, onChange, onActivate }: Props) {
  const [draft, setDraft] = useState("");
  const [paletteOpen, setPaletteOpen] = useState(false);
  const paletteId = useId();
  const paletteTriggerRef = useRef<HTMLButtonElement>(null);
  const presetCount = TAG_CATEGORIES.reduce((count, category) => count + appliedCount(tags, category), 0);

  function addTag(name: string) {
    const next = name.trim();
    if (!next) {
      return;
    }
    if (!tags.some((tag) => tag.toLowerCase() === next.toLowerCase())) {
      onChange([...tags, next]);
    }
    setDraft("");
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
                  onClick={(event) => onActivate(tag, event.ctrlKey || event.metaKey)}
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
      <div className="tag-palette-launcher">
        <button
          ref={paletteTriggerRef}
          type="button"
          className="secondary tag-palette-trigger"
          disabled={busy}
          aria-expanded={paletteOpen}
          aria-controls={paletteOpen ? paletteId : undefined}
          onClick={() => setPaletteOpen((open) => !open)}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown") {
              event.preventDefault();
              setPaletteOpen(true);
              requestAnimationFrame(() => document.getElementById(paletteId)?.querySelector<HTMLButtonElement>("button")?.focus());
            }
          }}
        >
          Browse tags{presetCount > 0 ? ` · ${presetCount} applied` : ""}
        </button>
        {paletteOpen ? (
          <TagPaletteDialog
            id={paletteId}
            anchorRef={paletteTriggerRef}
            tags={tags}
            busy={busy}
            onChange={onChange}
            onClose={() => setPaletteOpen(false)}
          />
        ) : null}
      </div>
      <div className="tag-add">
        <TagAutocomplete
          tags={tags}
          value={draft}
          onChange={setDraft}
          onAdd={addTag}
          disabled={busy}
        />
        <button type="button" className="secondary" disabled={busy || draft.trim().length === 0} onClick={() => addTag(draft)}>
          Add tag
        </button>
      </div>
    </div>
  );
}

type AutocompleteProps = {
  /** Tags already applied; these are excluded from the suggestions. */
  tags: string[];
  value: string;
  onChange: (value: string) => void;
  onAdd: (tag: string) => void;
  disabled?: boolean;
  placeholder?: string;
  ariaLabel?: string;
  className?: string;
  inputClassName?: string;
};

export function TagAutocomplete({
  tags,
  value,
  onChange,
  onAdd,
  disabled = false,
  placeholder = "Add a tag",
  ariaLabel,
  className,
  inputClassName,
}: AutocompleteProps) {
  const listId = useId();
  const [knownTags, setKnownTags] = useState<string[]>([]);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const suggestions = suggestTags(knownTags, tags, value);
  const expanded = open && !disabled && suggestions.length > 0;
  const activeId = expanded && suggestions[activeIndex] ? `${listId}-${activeIndex}` : undefined;
  // Compare contents so callers can derive their applied tags without refetching
  // the catalogue on every keystroke. Recheck on focus to include newly added tags.
  const appliedTagsKey = JSON.stringify(tags);

  useEffect(() => {
    if (!open || disabled) {
      return;
    }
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
  }, [appliedTagsKey, open, disabled]);

  function addTag(name: string) {
    const next = name.trim();
    if (disabled || !next) {
      return;
    }
    onAdd(next);
    onChange("");
    setActiveIndex(-1);
    setOpen(false);
  }

  function onSuggestKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      if (!open) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      setActiveIndex(-1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      addTag(expanded && suggestions[activeIndex] ? suggestions[activeIndex] : value);
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (suggestions.length === 0) {
        return;
      }
      event.preventDefault();
      setOpen(true);
      if (event.key === "ArrowDown") {
        setActiveIndex((current) => (!expanded ? 0 : (current + 1) % suggestions.length));
      } else {
        setActiveIndex((current) => (!expanded || current <= 0 ? suggestions.length - 1 : current - 1));
      }
    }
  }

  return (
    <div className={className ? `tag-suggest ${className}` : "tag-suggest"}>
      <input
        className={inputClassName}
        value={value}
        placeholder={placeholder}
        aria-label={ariaLabel}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={expanded}
        aria-controls={expanded ? listId : undefined}
        aria-activedescendant={activeId}
        autoComplete="off"
        disabled={disabled}
        onChange={(event) => {
          onChange(event.target.value);
          setActiveIndex(-1);
          setOpen(true);
        }}
        onFocus={() => {
          setActiveIndex(-1);
          setOpen(true);
        }}
        onBlur={() => {
          setOpen(false);
          setActiveIndex(-1);
        }}
        onKeyDown={onSuggestKey}
      />
      {expanded ? (
        <ul className="tag-suggest-list" id={listId} role="listbox" aria-label="Tag suggestions">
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
    });
}
