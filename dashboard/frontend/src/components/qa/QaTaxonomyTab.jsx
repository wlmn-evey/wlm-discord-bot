import React, { useState } from 'react';
import { PlusIcon, TagIcon, TrashIcon } from '@heroicons/react/24/outline';
import ConfirmDialog from '../ConfirmDialog';

export default function QaTaxonomyTab({
  categories,
  tags,
  forumChannels,
  isAdmin,
  busy,
  onCreateCategory,
  onUpdateCategory,
  onDeleteCategory,
  onCreateTag,
  onDeleteTag,
}) {
  const [catName, setCatName] = useState('');
  const [catDesc, setCatDesc] = useState('');
  const [catOrder, setCatOrder] = useState('0');
  const [catForumId, setCatForumId] = useState('');
  const [tagName, setTagName] = useState('');
  const [deleteTarget, setDeleteTarget] = useState(null);

  const forumNameById = new Map((forumChannels || []).map((ch) => [String(ch.id), ch.name]));

  const handleAddCategory = async (e) => {
    e.preventDefault();
    if (!catName.trim()) return;
    const ok = await onCreateCategory({
      name: catName.trim(),
      description: catDesc.trim() || null,
      display_order: Number(catOrder) || 0,
      forum_channel_id: catForumId || null,
    });
    if (ok) {
      setCatName('');
      setCatDesc('');
      setCatOrder('0');
      setCatForumId('');
    }
  };

  const handleAddTag = async (e) => {
    e.preventDefault();
    if (!tagName.trim()) return;
    const ok = await onCreateTag({ name: tagName.trim() });
    if (ok) {
      setTagName('');
    }
  };

  return (
    <div className="grid grid-cols-1 lg:grid-cols-2 gap-6 items-start">
      {/* Categories */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4">
          <h2 className="font-display text-base font-bold text-ink">Question Categories</h2>
          <p className="text-xs text-ink-muted mt-0.5">
            Members pick a category when asking a question. Categories with existing questions cannot be deleted; disable them instead.
          </p>
        </div>

        {isAdmin && (
          <form onSubmit={handleAddCategory} className="bg-inset/40 px-5 py-4 space-y-2.5">
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
              <input
                type="text"
                maxLength={60}
                value={catName}
                onChange={(e) => setCatName(e.target.value)}
                placeholder="Category name (e.g. Pronouns & Language)"
                aria-label="New category name"
                className="sm:col-span-2 rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
              />
              <input
                type="number"
                value={catOrder}
                onChange={(e) => setCatOrder(e.target.value)}
                placeholder="Order"
                title="Display order (lower first)"
                aria-label="Category display order"
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div className="flex flex-wrap gap-2">
              <input
                type="text"
                maxLength={200}
                value={catDesc}
                onChange={(e) => setCatDesc(e.target.value)}
                placeholder="Short description shown in Discord dropdown (optional)"
                aria-label="Category description"
                className="flex-1 min-w-[200px] rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
              />
              {(forumChannels || []).length > 0 && (
                <select
                  value={catForumId}
                  onChange={(e) => setCatForumId(e.target.value)}
                  title="Optional Discord Forum override for this category"
                  aria-label="Category Forum channel override"
                  className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink focus-visible:ring-2 focus-visible:ring-accent"
                >
                  <option value="">Default Q&amp;A Forum</option>
                  {(forumChannels || []).map((ch) => (
                    <option key={ch.id} value={ch.id}>
                      Forum: #{ch.name}
                    </option>
                  ))}
                </select>
              )}
              <button
                type="submit"
                disabled={busy || !catName.trim()}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                <PlusIcon className="h-4 w-4" aria-hidden="true" /> Add
              </button>
            </div>
          </form>
        )}

        {categories.length === 0 ? (
          <p className="bg-card px-5 py-8 text-sm text-ink-muted text-center">
            No categories yet. Add at least one category so members can use{' '}
            <code className="font-mono text-accent-ink">/qa ask</code>.
          </p>
        ) : (
          <div className="divide-y divide-line bg-card">
            {categories.map((cat) => (
              <div
                key={cat.id}
                className="px-5 py-3.5 flex items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold text-ink text-sm">{cat.name}</span>
                    <span className="text-xs text-ink-muted font-mono">/{cat.slug}</span>
                    <span
                      className={`text-[11px] font-semibold px-2 py-0.5 rounded-md border ${
                        cat.enabled
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {cat.enabled ? 'Enabled' : 'Disabled'}
                    </span>
                  </div>
                  {cat.description && (
                    <p className="text-xs text-ink-secondary mt-0.5">{cat.description}</p>
                  )}
                  <p className="text-xs text-ink-muted mt-1 font-mono tabular-nums">
                    {cat.question_count} question{cat.question_count === 1 ? '' : 's'} · order{' '}
                    {cat.display_order}
                    {cat.forum_channel_id && (
                      <>
                        {' · '}
                        <span className="text-accent-ink font-sans font-medium">
                          Forum: #{forumNameById.get(String(cat.forum_channel_id)) || cat.forum_channel_id}
                        </span>
                      </>
                    )}
                  </p>
                </div>
                {isAdmin && (
                  <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                    {(forumChannels || []).length > 0 && (
                      <select
                        disabled={busy}
                        value={cat.forum_channel_id || ''}
                        onChange={(e) =>
                          onUpdateCategory(cat.id, {
                            forum_channel_id: e.target.value || null,
                          })
                        }
                        title="Discord Forum channel override for this category"
                        aria-label={`Forum override for ${cat.name}`}
                        className="rounded-lg text-xs bg-canvas border border-line px-2 py-1 text-ink max-w-[150px]"
                      >
                        <option value="">Default Forum</option>
                        {(forumChannels || []).map((ch) => (
                          <option key={ch.id} value={ch.id}>
                            #{ch.name}
                          </option>
                        ))}
                      </select>
                    )}
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => onUpdateCategory(cat.id, { enabled: !cat.enabled })}
                      className="wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-40"
                    >
                      {cat.enabled ? 'Disable' : 'Enable'}
                    </button>
                    <button
                      type="button"
                      disabled={busy || cat.question_count > 0}
                      title={
                        cat.question_count > 0
                          ? 'Cannot delete a category that has questions; disable it instead.'
                          : 'Delete category'
                      }
                      onClick={() => setDeleteTarget({ kind: 'category', item: cat })}
                      className="wlm-pressable p-1.5 rounded-lg text-clay-ink hover:bg-clay-bg disabled:opacity-30"
                      aria-label={`Delete category ${cat.name}`}
                    >
                      <TrashIcon className="h-4 w-4" />
                    </button>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Tags */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4">
          <h2 className="font-display text-base font-bold text-ink flex items-center gap-2">
            <TagIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" /> Q&amp;A Tags
          </h2>
          <p className="text-xs text-ink-muted mt-0.5">
            Members can pick up to 5 tags when submitting a question in Discord, and moderators can adjust tags anytime.
          </p>
        </div>

        {isAdmin && (
          <form onSubmit={handleAddTag} className="bg-inset/40 px-5 py-4 flex flex-wrap gap-2">
            <input
              type="text"
              maxLength={40}
              value={tagName}
              onChange={(e) => setTagName(e.target.value)}
              placeholder="New tag name (e.g. workplace, family, healthcare)"
              aria-label="New tag name"
              className="flex-1 min-w-[200px] rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
            <button
              type="submit"
              disabled={busy || !tagName.trim()}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
            >
              <PlusIcon className="h-4 w-4" aria-hidden="true" /> Add Tag
            </button>
          </form>
        )}

        <div className="bg-card p-5">
          {tags.length === 0 ? (
            <p className="text-sm text-ink-muted py-4 text-center">No tags created yet.</p>
          ) : (
            <div className="flex flex-wrap gap-2">
              {tags.map((tag) => (
                <div
                  key={tag.id}
                  className="inline-flex items-center gap-2 px-3 py-1.5 rounded-lg bg-inset border border-line text-sm text-ink"
                >
                  <span className="font-medium">#{tag.name}</span>
                  <span className="text-xs font-mono text-ink-muted tabular-nums">
                    ({tag.question_count})
                  </span>
                  {isAdmin && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setDeleteTarget({ kind: 'tag', item: tag })}
                      className="text-ink-muted hover:text-clay-ink disabled:opacity-40"
                      aria-label={`Delete tag ${tag.name}`}
                    >
                      <TrashIcon className="h-3.5 w-3.5" />
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      </section>

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        title={
          deleteTarget?.kind === 'category'
            ? `Delete category "${deleteTarget.item.name}"?`
            : `Delete tag "#${deleteTarget?.item?.name}"?`
        }
        description={
          deleteTarget?.kind === 'category'
            ? 'This permanently removes the unused category.'
            : 'This removes the tag from all tagged questions.'
        }
        confirmLabel="Delete"
        variant="danger"
        busy={busy}
        onCancel={() => {
          if (!busy) setDeleteTarget(null);
        }}
        onConfirm={async () => {
          if (!deleteTarget) return;
          const ok =
            deleteTarget.kind === 'category'
              ? await onDeleteCategory(deleteTarget.item.id)
              : await onDeleteTag(deleteTarget.item.id);
          if (ok) {
            setDeleteTarget(null);
          }
        }}
      />
    </div>
  );
}
