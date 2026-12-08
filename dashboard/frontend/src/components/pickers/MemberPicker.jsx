import React, { useEffect, useMemo, useState } from 'react';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import ResourceCombobox from './ResourceCombobox';

const SNOWFLAKE_RE = /^\d{15,22}$/;

/**
 * Searchable single- and multi-select Discord member picker backed by
 * `GET /api/members?q=...`, with fallback support for pasting a raw Discord
 * User ID when the member is not cached.
 */
export default function MemberPicker({
  id,
  label,
  ariaLabel,
  helperText,
  value,
  onChange,
  multiple = false,
  emptyLabel = 'Select a member',
  placeholder = 'Search server members by name or ID...',
  disabled = false,
  allowClear = true,
  excludeBots = true,
  compact = false,
  onFocusField,
  className = '',
}) {
  const [query, setQuery] = useState('');
  const [results, setResults] = useState([]);
  const [loading, setLoading] = useState(false);
  const [knownMembers, setKnownMembers] = useState(() => new Map());
  const searchGuard = useAbortableRequest();

  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      searchGuard.abort();
      setResults([]);
      setLoading(false);
      return undefined;
    }

    const timer = window.setTimeout(async () => {
      const { signal, isCurrent } = searchGuard.begin();
      try {
        setLoading(true);
        const params = new URLSearchParams({ q: trimmed, limit: '12' });
        const data = await apiFetch(`/api/members?${params.toString()}`, { signal });
        if (!isCurrent()) return;
        const rows = Array.isArray(data?.members) ? data.members : [];
        const filtered = excludeBots ? rows.filter((m) => !m.is_bot && !m.bot) : rows;
        setResults(filtered);
        setKnownMembers((prev) => {
          const next = new Map(prev);
          for (const m of filtered) {
            const uid = String(m.user_id || m.id || '');
            if (uid) next.set(uid, m);
          }
          return next;
        });
      } catch (err) {
        if (!isAbortError(err) && isCurrent()) {
          setResults([]);
        }
      } finally {
        if (isCurrent()) {
          setLoading(false);
        }
      }
    }, 200);

    return () => window.clearTimeout(timer);
  }, [query, excludeBots, searchGuard]);

  const options = useMemo(() => {
    const list = results.map((m) => {
      const uid = String(m.user_id || m.id);
      const displayName = m.display_name || m.nick || m.global_name || m.username || `User ${uid}`;
      const username = m.username ? `@${m.username}` : '';
      return {
        value: uid,
        label: displayName,
        username,
        avatarUrl: m.avatar_url || null,
        searchText: `${displayName} ${username} ${uid}`,
        member: m,
      };
    });

    const trimmed = query.trim();
    if (SNOWFLAKE_RE.test(trimmed) && !list.some((o) => o.value === trimmed)) {
      list.push({
        value: trimmed,
        label: `Discord User ${trimmed}`,
        username: 'Direct ID',
        avatarUrl: null,
        searchText: trimmed,
        member: null,
      });
    }

    return list;
  }, [results, query]);

  const selectedChips = useMemo(() => {
    if (!multiple || !Array.isArray(value)) return [];
    return value.map((rawId) => {
      const uid = String(rawId);
      const cached = knownMembers.get(uid);
      const name = cached
        ? cached.display_name || cached.nick || cached.username || uid
        : `User ${uid}`;
      return {
        value: uid,
        label: cached?.username && name !== cached.username ? `${name} (@${cached.username})` : name,
        tone: 'default',
      };
    });
  }, [multiple, value, knownMembers]);

  const singleDisplayName = useMemo(() => {
    if (multiple || !value) return null;
    const uid = String(value);
    const cached = knownMembers.get(uid);
    if (!cached) return `User ${uid}`;
    return cached.display_name || cached.nick || cached.username || `User ${uid}`;
  }, [multiple, value, knownMembers]);

  return (
    <ResourceCombobox
      id={id}
      label={label}
      ariaLabel={ariaLabel}
      helperText={helperText}
      value={value}
      onChange={(nextVal) => {
        onChange(nextVal);
        if (!multiple) setQuery('');
      }}
      multiple={multiple}
      options={options}
      selectedChips={selectedChips}
      emptyLabel={emptyLabel}
      placeholder={placeholder}
      searchPlaceholder="Type a member name, @username, or Discord User ID..."
      noResultsLabel={
        query.trim()
          ? 'No matching members found. You can also paste an 18-digit Discord User ID.'
          : 'Start typing a member name or paste a Discord User ID.'
      }
      allowClear={allowClear}
      disabled={disabled}
      compact={compact}
      searchValue={query}
      onSearchChange={setQuery}
      loadingOptions={loading}
      onFocusField={onFocusField}
      className={className}
      renderValue={(opt, rawVal) => {
        if (!rawVal) return <span className="text-ink-muted">{placeholder}</span>;
        return (
          <span className="font-medium text-ink truncate">
            {opt?.label || singleDisplayName || `User ${String(rawVal)}`}
          </span>
        );
      }}
      renderOption={(opt) => (
        <div className="flex items-center justify-between gap-2 min-w-0">
          <div className="flex items-center gap-2 min-w-0">
            {opt.avatarUrl ? (
              <img
                src={opt.avatarUrl}
                alt=""
                className="h-5 w-5 rounded-full object-cover shrink-0 bg-inset"
              />
            ) : (
              <span
                aria-hidden="true"
                className="h-5 w-5 rounded-full bg-inset border border-line text-[10px] font-semibold text-ink-muted inline-flex items-center justify-center shrink-0"
              >
                {(opt.label || '?').charAt(0).toUpperCase()}
              </span>
            )}
            <span className="truncate font-medium text-ink">{opt.label}</span>
            {opt.username && (
              <span className="text-[11px] text-ink-muted truncate">{opt.username}</span>
            )}
          </div>
          <span className="font-mono text-[10px] text-ink-muted shrink-0">{opt.value}</span>
        </div>
      )}
    />
  );
}
