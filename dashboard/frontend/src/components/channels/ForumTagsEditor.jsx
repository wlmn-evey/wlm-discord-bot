import React, { useState } from 'react';
import {
  PlusIcon,
  ShieldCheckIcon,
  TagIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';

const MAX_FORUM_TAGS = 20;
const MAX_TAG_NAME = 20;
const MAX_UNICODE_EMOJI_CHARS = 64;

/**
 * Reusable Forum Tags editor (up to 20 tags).
 * Strictly preserves existing `tag.id` values on edit so Discord never deletes and recreates
 * existing tags (which would untag existing forum posts).
 */
function ForumTagsEditor({
  tags = [],
  guildEmojis = [],
  disabled = false,
  onChange,
}) {
  const [newName, setNewName] = useState('');
  const [newModerated, setNewModerated] = useState(false);
  const [newEmojiMode, setNewEmojiMode] = useState('none');
  const [newEmojiUnicode, setNewEmojiUnicode] = useState('');
  const [newEmojiCustomId, setNewEmojiCustomId] = useState('');
  const [addError, setAddError] = useState('');

  const handleAddTag = () => {
    const trimmed = newName.trim();
    if (!trimmed) {
      setAddError('Enter a tag name first.');
      return;
    }
    if (Array.from(trimmed).length > MAX_TAG_NAME) {
      setAddError(`Tag names cannot exceed ${MAX_TAG_NAME} characters.`);
      return;
    }
    const normalizedNew = trimmed.toLowerCase();
    if (tags.some((t) => (t.name || '').trim().toLowerCase() === normalizedNew)) {
      setAddError('A tag with that name already exists.');
      return;
    }
    if (tags.length >= MAX_FORUM_TAGS) {
      setAddError(`Forum channels support at most ${MAX_FORUM_TAGS} tags.`);
      return;
    }
    let emoji_id = null;
    let emoji_name = null;
    if (newEmojiMode === 'unicode' && newEmojiUnicode.trim()) {
      const trimmedEmoji = newEmojiUnicode.trim();
      if (Array.from(trimmedEmoji).length > MAX_UNICODE_EMOJI_CHARS) {
        setAddError(`Unicode emoji cannot exceed ${MAX_UNICODE_EMOJI_CHARS} characters.`);
        return;
      }
      emoji_name = trimmedEmoji;
    } else if (newEmojiMode === 'custom' && newEmojiCustomId) {
      emoji_id = newEmojiCustomId;
    }

    onChange([
      ...tags,
      {
        id: null,
        name: trimmed,
        moderated: newModerated,
        emoji_id,
        emoji_name,
      },
    ]);
    setNewName('');
    setNewModerated(false);
    setNewEmojiMode('none');
    setNewEmojiUnicode('');
    setNewEmojiCustomId('');
    setAddError('');
  };

  const handleUpdateTag = (index, patch) => {
    const next = tags.map((tag, i) => (i === index ? { ...tag, ...patch } : tag));
    onChange(next);
  };

  const handleRemoveTag = (index) => {
    onChange(tags.filter((_, i) => i !== index));
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <TagIcon className="h-4 w-4 text-ink-muted" aria-hidden="true" />
          <span className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
            Forum Tags
          </span>
        </div>
        <span className="text-xs font-mono tabular-nums text-ink-muted">
          {tags.length} / {MAX_FORUM_TAGS}
        </span>
      </div>

      {tags.length === 0 ? (
        <p className="text-xs text-ink-muted bg-inset border border-line rounded-xl px-3 py-2.5">
          No forum tags configured yet. Add up to {MAX_FORUM_TAGS} tags to help members categorize posts.
        </p>
      ) : (
        <ul className="space-y-2">
          {tags.map((tag, idx) => {
            const key = tag.id ? `tag-${tag.id}` : `new-tag-${idx}`;
            // [STUDIO-15] Use `!= null` instead of truthiness so backspacing `emoji_name` to `""`
            // (or leaving custom emoji on the blank prompt) keeps the editor input mounted.
            const currentEmojiKind =
              tag.emoji_id !== null && tag.emoji_id !== undefined
                ? 'custom'
                : tag.emoji_name !== null && tag.emoji_name !== undefined
                  ? 'unicode'
                  : 'none';
            const normalizedName = (tag.name || '').trim().toLowerCase();
            const isOverLength = Array.from((tag.name || '').trim()).length > MAX_TAG_NAME;
            const isDuplicateName =
              Boolean(normalizedName) &&
              tags.some(
                (other, otherIdx) =>
                  otherIdx !== idx && (other.name || '').trim().toLowerCase() === normalizedName
              );
            const hasUnknownCustomEmoji =
              currentEmojiKind === 'custom' &&
              Boolean(tag.emoji_id) &&
              !guildEmojis.some((em) => em.id === tag.emoji_id);
            return (
              <li
                key={key}
                className="bg-inset border border-line rounded-xl p-2.5 space-y-2"
              >
                <div className="flex items-center gap-2">
                  <input
                    type="text"
                    value={tag.name}
                    maxLength={MAX_TAG_NAME * 2}
                    disabled={disabled}
                    aria-label={`Tag ${idx + 1} name`}
                    onChange={(e) => handleUpdateTag(idx, { name: e.target.value })}
                    className="flex-1 min-w-0 px-2.5 py-1.5 rounded-lg text-sm bg-card border border-line text-ink disabled:opacity-60"
                  />
                  <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary shrink-0 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={Boolean(tag.moderated)}
                      disabled={disabled}
                      onChange={(e) => handleUpdateTag(idx, { moderated: e.target.checked })}
                      className="rounded border-line-strong text-accent focus:ring-accent"
                    />
                    <ShieldCheckIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                    <span>Mod only</span>
                  </label>
                  <button
                    type="button"
                    disabled={disabled}
                    onClick={() => handleRemoveTag(idx)}
                    aria-label={`Remove tag ${tag.name || idx + 1}`}
                    className="wlm-pressable p-1.5 rounded-lg text-ink-muted hover:text-clay-ink hover:bg-clay-bg disabled:opacity-50"
                  >
                    <TrashIcon className="h-4 w-4" aria-hidden="true" />
                  </button>
                </div>

                {isOverLength && (
                  <p className="text-[11px] text-clay-ink">
                    Tag names cannot exceed {MAX_TAG_NAME} characters.
                  </p>
                )}

                {isDuplicateName && (
                  <p className="text-[11px] text-clay-ink">
                    Duplicate tag name: Discord requires unique forum tag names.
                  </p>
                )}

                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <select
                    aria-label={`Tag ${idx + 1} emoji type`}
                    disabled={disabled}
                    value={currentEmojiKind}
                    onChange={(e) => {
                      const mode = e.target.value;
                      if (mode === 'none') {
                        handleUpdateTag(idx, { emoji_id: null, emoji_name: null });
                      } else if (mode === 'unicode') {
                        handleUpdateTag(idx, {
                          emoji_id: null,
                          emoji_name:
                            tag.emoji_name !== null && tag.emoji_name !== undefined
                              ? tag.emoji_name
                              : '📌',
                        });
                      } else if (mode === 'custom') {
                        handleUpdateTag(idx, {
                          emoji_id: tag.emoji_id || guildEmojis[0]?.id || '',
                          emoji_name: null,
                        });
                      }
                    }}
                    className="px-2 py-1 rounded-lg bg-card border border-line text-ink text-xs disabled:opacity-60"
                  >
                    <option value="none">No emoji</option>
                    <option value="unicode">Unicode emoji</option>
                    {(guildEmojis.length > 0 || currentEmojiKind === 'custom') && (
                      <option value="custom">Server emoji</option>
                    )}
                  </select>

                  {currentEmojiKind === 'unicode' && (
                    <input
                      type="text"
                      value={tag.emoji_name ?? ''}
                      disabled={disabled}
                      aria-label={`Tag ${idx + 1} unicode emoji`}
                      placeholder="📌"
                      maxLength={MAX_UNICODE_EMOJI_CHARS}
                      onChange={(e) =>
                        handleUpdateTag(idx, {
                          emoji_id: null,
                          emoji_name: e.target.value,
                        })
                      }
                      className="w-20 px-2 py-1 rounded-lg bg-card border border-line text-ink text-xs"
                    />
                  )}

                  {currentEmojiKind === 'custom' && (
                    <select
                      aria-label={`Tag ${idx + 1} server emoji`}
                      disabled={disabled}
                      value={tag.emoji_id ?? ''}
                      onChange={(e) =>
                        handleUpdateTag(idx, {
                          emoji_id: e.target.value,
                          emoji_name: null,
                        })
                      }
                      className="px-2 py-1 rounded-lg bg-card border border-line text-ink text-xs max-w-[180px]"
                    >
                      <option value="">Choose emoji</option>
                      {hasUnknownCustomEmoji && (
                        <option value={tag.emoji_id}>Custom emoji ({tag.emoji_id})</option>
                      )}
                      {guildEmojis.map((em) => (
                        <option key={em.id} value={em.id}>
                          :{em.name}:
                        </option>
                      ))}
                    </select>
                  )}

                  {tag.id && (
                    <span className="ml-auto text-[11px] font-mono text-ink-muted">
                      ID preserved
                    </span>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}

      {!disabled && tags.length < MAX_FORUM_TAGS && (
        <div className="border border-dashed border-line-strong rounded-xl p-3 space-y-2.5 bg-card">
          <div className="flex flex-wrap items-center gap-2">
            <input
              type="text"
              value={newName}
              maxLength={MAX_TAG_NAME * 2}
              placeholder="New tag name (max 20 chars)"
              aria-label="New forum tag name"
              onChange={(e) => {
                setNewName(e.target.value);
                if (addError) setAddError('');
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  handleAddTag();
                }
              }}
              className="flex-1 min-w-[160px] px-2.5 py-1.5 rounded-lg text-sm bg-inset border border-line text-ink"
            />
            <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={newModerated}
                onChange={(e) => setNewModerated(e.target.checked)}
                className="rounded border-line-strong text-accent"
              />
              <span>Mod only</span>
            </label>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <select
                aria-label="New tag emoji type"
                value={newEmojiMode}
                onChange={(e) => setNewEmojiMode(e.target.value)}
                className="px-2 py-1 rounded-lg bg-inset border border-line text-ink text-xs"
              >
                <option value="none">No emoji</option>
                <option value="unicode">Unicode emoji</option>
                {guildEmojis.length > 0 && <option value="custom">Server emoji</option>}
              </select>

              {newEmojiMode === 'unicode' && (
                <input
                  type="text"
                  value={newEmojiUnicode}
                  placeholder="📌"
                  maxLength={MAX_UNICODE_EMOJI_CHARS}
                  aria-label="New tag unicode emoji"
                  onChange={(e) => setNewEmojiUnicode(e.target.value)}
                  className="w-20 px-2 py-1 rounded-lg bg-inset border border-line text-ink text-xs"
                />
              )}

              {newEmojiMode === 'custom' && (
                <select
                  aria-label="New tag server emoji"
                  value={newEmojiCustomId}
                  onChange={(e) => setNewEmojiCustomId(e.target.value)}
                  className="px-2 py-1 rounded-lg bg-inset border border-line text-ink text-xs max-w-[180px]"
                >
                  <option value="">Choose emoji</option>
                  {guildEmojis.map((em) => (
                    <option key={em.id} value={em.id}>
                      :{em.name}:
                    </option>
                  ))}
                </select>
              )}
            </div>

            <button
              type="button"
              onClick={handleAddTag}
              className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border"
            >
              <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Add Tag
            </button>
          </div>

          {addError && <p className="text-xs text-clay-ink">{addError}</p>}
        </div>
      )}
    </div>
  );
}

export default ForumTagsEditor;
