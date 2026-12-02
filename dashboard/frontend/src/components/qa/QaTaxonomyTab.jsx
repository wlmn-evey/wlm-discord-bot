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
    <div className="grid grid-cols-1 lg:grid-cols-2 gap-6">
      {/* Categories */}
      <div className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-5 space-y-4">
        <div>
          <h3 className="text-base font-semibold text-white">Question Categories</h3>
          <p className="text-xs text-gray-400 mt-0.5">
            Members pick a category when asking a question. Categories with existing questions cannot be deleted — disable them instead.
          </p>
        </div>

        {isAdmin && (
          <form onSubmit={handleAddCategory} className="space-y-2.5 bg-gray-900/60 p-3.5 rounded-lg border border-gray-800">
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
              <input
                type="text"
                maxLength={60}
                value={catName}
                onChange={(e) => setCatName(e.target.value)}
                placeholder="Category name (e.g. Pronouns & Language)"
                className="sm:col-span-2 rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
              />
              <input
                type="number"
                value={catOrder}
                onChange={(e) => setCatOrder(e.target.value)}
                placeholder="Order"
                title="Display order (lower first)"
                className="rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white focus:outline-none focus:ring-2 focus:ring-indigo-500"
              />
            </div>
            <div className="flex flex-wrap gap-2">
              <input
                type="text"
                maxLength={200}
                value={catDesc}
                onChange={(e) => setCatDesc(e.target.value)}
                placeholder="Short description shown in Discord dropdown (optional)"
                className="flex-1 min-w-[200px] rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
              />
              {(forumChannels || []).length > 0 && (
                <select
                  value={catForumId}
                  onChange={(e) => setCatForumId(e.target.value)}
                  title="Optional Discord Forum override for this category"
                  className="rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white focus:outline-none focus:ring-2 focus:ring-indigo-500"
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
                className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
              >
                <PlusIcon className="h-4 w-4" /> Add
              </button>
            </div>
          </form>
        )}

        {categories.length === 0 ? (
          <p className="text-sm text-gray-400 py-4 text-center">
            No categories yet. Add at least one category so members can use <code>/qa ask</code>.
          </p>
        ) : (
          <div className="divide-y divide-gray-800">
            {categories.map((cat) => (
              <div key={cat.id} className="py-3 flex items-start justify-between gap-3">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="font-medium text-white text-sm">{cat.name}</span>
                    <span className="text-xs text-gray-400 font-mono">/{cat.slug}</span>
                    <span
                      className={`text-xs px-2 py-0.5 rounded-full border ${
                        cat.enabled
                          ? 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30'
                          : 'bg-gray-700/50 text-gray-400 border-gray-600'
                      }`}
                    >
                      {cat.enabled ? 'Enabled' : 'Disabled'}
                    </span>
                  </div>
                  {cat.description && (
                    <p className="text-xs text-gray-400 mt-0.5">{cat.description}</p>
                  )}
                  <p className="text-xs text-gray-500 mt-1">
                    {cat.question_count} question{cat.question_count === 1 ? '' : 's'} · order {cat.display_order}
                    {cat.forum_channel_id && (
                      <>
                        {' · '}
                        <span className="text-indigo-300">
                          Forum: #{forumNameById.get(String(cat.forum_channel_id)) || cat.forum_channel_id}
                        </span>
                      </>
                    )}
                  </p>
                </div>
                {isAdmin && (
                  <div className="flex items-center gap-1.5 shrink-0">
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
                        className="rounded-md text-xs bg-gray-900 border border-gray-700 px-2 py-1 text-gray-200 max-w-[150px]"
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
                      className="px-2.5 py-1 rounded-md text-xs bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
                    >
                      {cat.enabled ? 'Disable' : 'Enable'}
                    </button>
                    <button
                      type="button"
                      disabled={busy || cat.question_count > 0}
                      title={
                        cat.question_count > 0
                          ? 'Cannot delete a category that has questions — disable it instead.'
                          : 'Delete category'
                      }
                      onClick={() => setDeleteTarget({ kind: 'category', item: cat })}
                      className="p-1.5 rounded-md text-rose-400 hover:bg-rose-950/50 disabled:opacity-30"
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
      </div>

      {/* Tags */}
      <div className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-5 space-y-4">
        <div>
          <h3 className="text-base font-semibold text-white flex items-center gap-2">
            <TagIcon className="h-5 w-5 text-indigo-400" /> Q&A Tags
          </h3>
          <p className="text-xs text-gray-400 mt-0.5">
            Members can pick up to 5 tags when submitting a question in Discord, and moderators can adjust tags anytime.
          </p>
        </div>

        {isAdmin && (
          <form onSubmit={handleAddTag} className="flex gap-2 bg-gray-900/60 p-3.5 rounded-lg border border-gray-800">
            <input
              type="text"
              maxLength={40}
              value={tagName}
              onChange={(e) => setTagName(e.target.value)}
              placeholder="New tag name (e.g. workplace, family, healthcare)"
              className="flex-1 rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
            />
            <button
              type="submit"
              disabled={busy || !tagName.trim()}
              className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
            >
              <PlusIcon className="h-4 w-4" /> Add Tag
            </button>
          </form>
        )}

        {tags.length === 0 ? (
          <p className="text-sm text-gray-400 py-4 text-center">No tags created yet.</p>
        ) : (
          <div className="flex flex-wrap gap-2">
            {tags.map((tag) => (
              <div
                key={tag.id}
                className="inline-flex items-center gap-2 px-3 py-1.5 rounded-full bg-gray-900 border border-gray-700 text-sm text-gray-200"
              >
                <span>#{tag.name}</span>
                <span className="text-xs text-gray-500">({tag.question_count})</span>
                {isAdmin && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => setDeleteTarget({ kind: 'tag', item: tag })}
                    className="text-gray-500 hover:text-rose-400"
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
