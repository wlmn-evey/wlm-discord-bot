import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  CheckIcon,
  ChevronUpDownIcon,
  MagnifyingGlassIcon,
  PlusCircleIcon,
  SparklesIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';

/**
 * Accessible searchable single- and multi-select combobox styled per DESIGN.md.
 * - Portals its dropdown via `ModalPortal` so it is never clipped inside modals or cards
 * - Integrates with the LIFO `useFocusTrap` and `useModalEscape` stacks
 * - Supports grouped options, smart suggestion highlight, async search, and an
 *   always-visible inline bot-creation footer action
 */
export default function ResourceCombobox({
  id,
  label,
  ariaLabel,
  helperText,
  headerStatus = null,
  value,
  onChange,
  multiple = false,
  options = [],
  selectedChips = [],
  renderOption,
  renderValue,
  emptyLabel = 'Not assigned',
  placeholder,
  searchPlaceholder = 'Search...',
  noResultsLabel = 'No matches found.',
  allowClear = true,
  disabled = false,
  compact = false,
  suggestedOption = null,
  suggestedReason = '',
  searchValue,
  onSearchChange,
  loadingOptions = false,
  createAction = null,
  onFocusField,
  className = '',
}) {
  const autoId = useId();
  const triggerId = id || `picker-${autoId}`;
  const listboxId = `${triggerId}-listbox`;

  const triggerRef = useRef(null);
  const popoverRef = useRef(null);
  const searchInputRef = useRef(null);

  const [open, setOpen] = useState(false);
  const [internalQuery, setInternalQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [coords, setCoords] = useState(null);

  const isControlledSearch = typeof onSearchChange === 'function';
  const query = isControlledSearch ? searchValue || '' : internalQuery;

  const setQuery = useCallback(
    (next) => {
      if (isControlledSearch) {
        onSearchChange(next);
      } else {
        setInternalQuery(next);
      }
      setActiveIndex(0);
    },
    [isControlledSearch, onSearchChange]
  );

  const selectedSet = useMemo(() => {
    if (multiple) {
      return new Set((Array.isArray(value) ? value : []).map((v) => String(v)));
    }
    return value ? new Set([String(value)]) : new Set();
  }, [multiple, value]);

  const closePopover = useCallback(() => {
    setOpen(false);
    if (!isControlledSearch) {
      setInternalQuery('');
    }
  }, [isControlledSearch]);

  useFocusTrap(popoverRef, open, { initialFocusRef: searchInputRef });
  useModalEscape(open, closePopover, false);

  const updateCoords = useCallback(() => {
    const el = triggerRef.current;
    if (!el || typeof el.getBoundingClientRect !== 'function') return;
    const rect = el.getBoundingClientRect();
    const viewportW = typeof window !== 'undefined' ? window.innerWidth : 1024;
    const viewportH = typeof window !== 'undefined' ? window.innerHeight : 768;
    const width = Math.max(rect.width || 260, 260);
    const maxW = Math.max(240, viewportW - 16);
    const clampedW = Math.min(width, maxW);
    const left = Math.max(8, Math.min(rect.left, viewportW - clampedW - 8));
    const spaceBelow = viewportH - rect.bottom;
    const openUpward = spaceBelow < 240 && rect.top > 260;
    const top = openUpward ? Math.max(8, rect.top - 8) : rect.bottom + 4;
    setCoords({
      top,
      left,
      width: clampedW,
      openUpward,
    });
  }, []);

  useEffect(() => {
    if (!open) return undefined;
    updateCoords();
    const onScrollOrResize = () => updateCoords();
    window.addEventListener('resize', onScrollOrResize);
    window.addEventListener('scroll', onScrollOrResize, true);
    return () => {
      window.removeEventListener('resize', onScrollOrResize);
      window.removeEventListener('scroll', onScrollOrResize, true);
    };
  }, [open, updateCoords]);

  useEffect(() => {
    if (!open) return undefined;
    const onMouseDown = (e) => {
      const target = e.target;
      if (triggerRef.current?.contains(target)) return;
      if (popoverRef.current?.contains(target)) return;
      closePopover();
    };
    document.addEventListener('mousedown', onMouseDown);
    return () => document.removeEventListener('mousedown', onMouseDown);
  }, [open, closePopover]);

  const normalizedQuery = query.trim().toLowerCase();

  const filteredOptions = useMemo(() => {
    if (isControlledSearch || !normalizedQuery) return options;
    return options.filter((opt) => {
      const haystack = `${opt.label || ''} ${opt.searchText || ''} ${opt.group || ''} ${opt.value || ''}`.toLowerCase();
      return haystack.includes(normalizedQuery);
    });
  }, [options, normalizedQuery, isControlledSearch]);

  const groupedOptions = useMemo(() => {
    const groups = [];
    const groupMap = new Map();
    for (const opt of filteredOptions) {
      const key = opt.group || '';
      if (!groupMap.has(key)) {
        const bucket = { group: key, items: [] };
        groupMap.set(key, bucket);
        groups.push(bucket);
      }
      groupMap.get(key).items.push(opt);
    }
    return groups;
  }, [filteredOptions]);

  const flatSelectable = useMemo(() => {
    const list = [];
    for (const bucket of groupedOptions) {
      for (const item of bucket.items) {
        list.push(item);
      }
    }
    return list;
  }, [groupedOptions]);

  const safeActiveIndex =
    flatSelectable.length > 0 ? Math.min(activeIndex, flatSelectable.length - 1) : -1;

  const handleSelectOption = useCallback(
    (opt) => {
      if (!opt || opt.disabled) return;
      const val = String(opt.value);
      if (multiple) {
        const current = Array.isArray(value) ? value.map(String) : [];
        const exists = current.includes(val);
        const next = exists ? current.filter((v) => v !== val) : [...current, val];
        onChange(next);
      } else {
        onChange(val);
        closePopover();
      }
    },
    [multiple, value, onChange, closePopover]
  );

  const handleClearSingle = useCallback(
    (e) => {
      e.stopPropagation();
      if (disabled) return;
      onChange('');
    },
    [disabled, onChange]
  );

  const handleRemoveChip = useCallback(
    (chipValue) => {
      if (disabled) return;
      const current = Array.isArray(value) ? value.map(String) : [];
      onChange(current.filter((v) => v !== String(chipValue)));
    },
    [disabled, value, onChange]
  );

  const handleTriggerCreate = useCallback(() => {
    if (!createAction || createAction.disabled) return;
    const typed = query.trim();
    closePopover();
    createAction.onTrigger?.(typed);
  }, [createAction, query, closePopover]);

  const handleSearchKeyDown = (e) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (flatSelectable.length > 0) {
        setActiveIndex((prev) => (prev + 1) % flatSelectable.length);
      }
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (flatSelectable.length > 0) {
        setActiveIndex((prev) => (prev - 1 + flatSelectable.length) % flatSelectable.length);
      }
    } else if (e.key === 'Home') {
      e.preventDefault();
      setActiveIndex(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      if (flatSelectable.length > 0) {
        setActiveIndex(flatSelectable.length - 1);
      }
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (safeActiveIndex >= 0 && flatSelectable[safeActiveIndex]) {
        handleSelectOption(flatSelectable[safeActiveIndex]);
      } else if (createAction && !createAction.disabled) {
        handleTriggerCreate();
      }
    }
  };

  const singleSelectedOption = useMemo(() => {
    if (multiple || !value) return null;
    const str = String(value);
    return options.find((o) => String(o.value) === str) || null;
  }, [multiple, value, options]);

  const showSuggestedBanner = Boolean(
    suggestedOption && !selectedSet.has(String(suggestedOption.value)) && !normalizedQuery
  );

  const dynamicCreateLabel = useMemo(() => {
    if (!createAction) return null;
    if (query.trim() && typeof createAction.queryLabel === 'function') {
      return createAction.queryLabel(query.trim());
    }
    return createAction.label;
  }, [createAction, query]);

  return (
    <div className={`space-y-1.5 ${className}`} onFocus={onFocusField}>
      {(label || headerStatus) && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          {label && (
            <label htmlFor={triggerId} className="block text-sm font-semibold text-ink">
              {label}
            </label>
          )}
          {headerStatus}
        </div>
      )}

      <div className="relative">
        <button
          ref={triggerRef}
          id={triggerId}
          type="button"
          role="combobox"
          disabled={disabled}
          aria-expanded={open}
          aria-haspopup="listbox"
          aria-controls={open ? listboxId : undefined}
          aria-label={!label ? ariaLabel || emptyLabel : undefined}
          onClick={() => {
            if (disabled) return;
            if (open) {
              closePopover();
            } else {
              updateCoords();
              setOpen(true);
            }
          }}
          className={`w-full flex items-center justify-between gap-2 rounded-lg bg-card border text-left transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-accent disabled:opacity-60 disabled:cursor-not-allowed ${
            open ? 'border-accent' : 'border-line hover:border-line-strong'
          } ${compact ? 'px-2.5 py-1.5 text-xs' : 'px-3 py-2 text-sm'}`}
        >
          <span className="min-w-0 flex-1 truncate">
            {multiple ? (
              selectedChips.length > 0 ? (
                <span className="text-ink font-medium">
                  {selectedChips.length} selected
                </span>
              ) : (
                <span className="text-ink-muted">{placeholder || emptyLabel}</span>
              )
            ) : renderValue ? (
              renderValue(singleSelectedOption, value)
            ) : singleSelectedOption ? (
              <span className="text-ink font-medium">{singleSelectedOption.label}</span>
            ) : value ? (
              <span className="text-ink-secondary">{String(value)}</span>
            ) : (
              <span className="text-ink-muted">{placeholder || emptyLabel}</span>
            )}
          </span>

          <span className="inline-flex items-center gap-1 shrink-0">
            {!multiple && allowClear && value && !disabled && (
              <span
                role="button"
                tabIndex={-1}
                aria-label={`Clear ${label || ariaLabel || 'selection'}`}
                onClick={handleClearSingle}
                className="p-0.5 rounded text-ink-muted hover:text-ink hover:bg-hover"
              >
                <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </span>
            )}
            <ChevronUpDownIcon className="h-4 w-4 text-ink-muted" aria-hidden="true" />
          </span>
        </button>
      </div>

      {/* Removable chips for multi-select */}
      {multiple && selectedChips.length > 0 && (
        <div className="flex flex-wrap gap-1.5 pt-0.5">
          {selectedChips.map((chip) => (
            <span
              key={chip.value}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border ${
                chip.tone === 'warning'
                  ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                  : chip.tone === 'danger'
                    ? 'bg-clay-bg text-clay-ink border-clay-border'
                    : 'bg-inset text-ink border-line'
              }`}
            >
              {chip.dotColor && (
                <span
                  aria-hidden="true"
                  className="h-2.5 w-2.5 rounded-full shrink-0"
                  style={{ backgroundColor: chip.dotColor }}
                />
              )}
              <span className="truncate max-w-[200px]">{chip.label}</span>
              {chip.badge && (
                <span className="font-mono text-[10px] opacity-85">({chip.badge})</span>
              )}
              {!disabled && (
                <button
                  type="button"
                  onClick={() => handleRemoveChip(chip.value)}
                  aria-label={`Remove ${chip.label}`}
                  className="text-current opacity-70 hover:opacity-100 rounded focus:outline-none focus-visible:ring-1 focus-visible:ring-accent"
                >
                  <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              )}
            </span>
          ))}
        </div>
      )}

      {helperText && <p className="text-xs text-ink-muted leading-relaxed">{helperText}</p>}

      {open && (
        <ModalPortal>
          <div
            ref={popoverRef}
            className="wlm-popover fixed z-[75] rounded-xl border border-line-strong bg-card shadow-lg overflow-hidden flex flex-col"
            style={
              coords
                ? {
                    left: `${coords.left}px`,
                    width: `${coords.width}px`,
                    ...(coords.openUpward
                      ? { bottom: `${Math.max(8, window.innerHeight - coords.top)}px` }
                      : { top: `${coords.top}px` }),
                  }
                : { top: '64px', left: '16px', width: '320px' }
            }
          >
            {/* Search bar */}
            <div className="p-2 border-b border-line bg-inset/35">
              <div className="relative">
                <MagnifyingGlassIcon
                  className="h-4 w-4 text-ink-muted absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
                  aria-hidden="true"
                />
                <input
                  ref={searchInputRef}
                  type="text"
                  role="searchbox"
                  aria-label={searchPlaceholder}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  onKeyDown={handleSearchKeyDown}
                  placeholder={searchPlaceholder}
                  className="w-full pl-8 pr-7 py-1.5 rounded-lg bg-card border border-line text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                />
                {query && (
                  <button
                    type="button"
                    onClick={() => setQuery('')}
                    aria-label="Clear search"
                    className="absolute right-2 top-1/2 -translate-y-1/2 text-ink-muted hover:text-ink"
                  >
                    <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
              </div>
            </div>

            {/* Smart suggested match highlight */}
            {showSuggestedBanner && (
              <div className="px-2.5 py-2 border-b border-line bg-sage-bg/55 flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <p className="inline-flex items-center gap-1 text-[11px] font-semibold text-sage-ink">
                    <SparklesIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    Suggested match
                  </p>
                  <p className="text-xs font-semibold text-ink truncate">
                    {suggestedOption.label}
                  </p>
                  {suggestedReason && (
                    <p className="text-[11px] text-ink-secondary truncate">{suggestedReason}</p>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => handleSelectOption(suggestedOption)}
                  className="wlm-pressable shrink-0 px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                >
                  Use match
                </button>
              </div>
            )}

            {/* Options listbox */}
            <div
              id={listboxId}
              role="listbox"
              aria-multiselectable={multiple || undefined}
              className="max-h-64 overflow-y-auto py-1 divide-y divide-line/40"
            >
              {!multiple && allowClear && !normalizedQuery && (
                <div className="px-1 py-0.5">
                  <button
                    type="button"
                    role="option"
                    aria-selected={!value}
                    onClick={() => {
                      onChange('');
                      closePopover();
                    }}
                    className={`w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg text-xs text-left transition-colors ${
                      !value
                        ? 'bg-accent-soft text-accent-ink font-semibold'
                        : 'text-ink-muted hover:bg-hover hover:text-ink'
                    }`}
                  >
                    <span>{emptyLabel}</span>
                    {!value && <CheckIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />}
                  </button>
                </div>
              )}

              {loadingOptions ? (
                <div className="px-3 py-4 text-xs text-ink-muted text-center">Searching...</div>
              ) : flatSelectable.length === 0 ? (
                <div className="px-3 py-4 text-center space-y-2.5">
                  <p className="text-xs text-ink-muted">{noResultsLabel}</p>
                  {createAction && !createAction.disabled && (
                    <button
                      type="button"
                      onClick={handleTriggerCreate}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                    >
                      <PlusCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      {dynamicCreateLabel}
                    </button>
                  )}
                </div>
              ) : (
                groupedOptions.map((bucket) => (
                  <div key={bucket.group || '__ungrouped'} className="py-1 px-1">
                    {bucket.group && (
                      <div className="px-2.5 py-1 font-mono text-[10px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                        {bucket.group}
                      </div>
                    )}
                    <div className="space-y-0.5">
                      {bucket.items.map((opt) => {
                        const flatIdx = flatSelectable.indexOf(opt);
                        const isSelected = selectedSet.has(String(opt.value));
                        const isActive = flatIdx === safeActiveIndex;
                        return (
                          <button
                            key={String(opt.value)}
                            type="button"
                            role="option"
                            disabled={opt.disabled}
                            aria-selected={isSelected}
                            onMouseEnter={() => setActiveIndex(flatIdx)}
                            onClick={() => handleSelectOption(opt)}
                            className={`w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg text-xs text-left transition-colors disabled:opacity-50 ${
                              isSelected
                                ? 'bg-accent-soft/85 text-ink font-semibold'
                                : isActive
                                  ? 'bg-hover text-ink'
                                  : 'text-ink-secondary hover:bg-hover hover:text-ink'
                            }`}
                          >
                            <span className="min-w-0 flex-1">
                              {renderOption ? renderOption(opt, isSelected) : opt.label}
                            </span>
                            {isSelected && (
                              <CheckIcon
                                className="h-3.5 w-3.5 text-accent-ink shrink-0"
                                aria-hidden="true"
                              />
                            )}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ))
              )}
            </div>

            {/* Footer: Done (multi) + Inline Bot Setup Action */}
            {(createAction || multiple) && (
              <div className="border-t border-line bg-inset/45 p-2 space-y-1.5">
                {createAction && (
                  <div className="space-y-1">
                    <button
                      type="button"
                      disabled={Boolean(createAction.disabled)}
                      onClick={handleTriggerCreate}
                      className={`w-full flex items-center gap-2 px-2.5 py-2 rounded-lg text-xs font-semibold text-left transition-colors ${
                        createAction.disabled
                          ? 'bg-inset text-ink-muted border border-line cursor-not-allowed opacity-75'
                          : createAction.tone === 'rehearsal'
                            ? 'wlm-pressable bg-ochre-bg hover:opacity-95 text-ochre-ink border border-ochre-border'
                            : 'wlm-pressable bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border'
                      }`}
                    >
                      <PlusCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{dynamicCreateLabel}</span>
                    </button>
                    {createAction.disabled && createAction.disabledReason && (
                      <p className="px-1 text-[11px] text-ochre-ink leading-snug">
                        {createAction.disabledReason}
                      </p>
                    )}
                    {!createAction.disabled && createAction.note && (
                      <p className="px-1 text-[11px] text-ochre-ink leading-snug">
                        {createAction.note}
                      </p>
                    )}
                  </div>
                )}

                {multiple && (
                  <div className="flex items-center justify-between gap-2 px-1 pt-0.5">
                    <span className="text-[11px] text-ink-muted tabular-nums">
                      {selectedChips.length} selected
                    </span>
                    <button
                      type="button"
                      onClick={closePopover}
                      className="wlm-pressable px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-card hover:bg-hover text-ink border border-line"
                    >
                      Done
                    </button>
                  </div>
                )}
              </div>
            )}
          </div>
        </ModalPortal>
      )}
    </div>
  );
}
