import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { AnimatePresence, motion } from 'motion/react';
import {
  GlobeAltIcon,
  MagnifyingGlassIcon,
  MoonIcon,
  PauseCircleIcon,
  ServerStackIcon,
  SparklesIcon,
  SunIcon,
  ViewColumnsIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { NAV_GROUPS } from '../navigation';
import { usePreferences } from '../context/PreferencesContext';
import { useModalEscape } from './modalStack';
import { useFocusTrap } from '../hooks/useFocusTrap';
import ModalPortal from './ModalPortal';

const HIGHLIGHT_SPRING = { type: 'spring', stiffness: 520, damping: 36, mass: 0.65 };

/**
 * Spring-animated Quick Jump command palette (Cmd+K / Ctrl+K) with gliding selection pill.
 */
export default function QuickJumpModal({
  open,
  onClose,
  guildId,
  activeGuild,
  user,
  connectedGuilds = [],
  isBotOwner = false,
  onBeforeNavigate,
}) {
  const navigate = useNavigate();
  const {
    resolvedTheme,
    transitionTheme,
    isCalmMotion,
    toggleCalmMotion,
    density,
    toggleDensity,
  } = usePreferences();

  const [query, setQuery] = useState('');
  const [selectedIndex, setSelectedIndex] = useState(0);
  const panelRef = useRef(null);
  const inputRef = useRef(null);
  const optionRefs = useRef([]);
  const listboxId = useId();

  useFocusTrap(panelRef, open, { initialFocusRef: inputRef });
  useModalEscape(open, onClose, false);

  useEffect(() => {
    if (!open) return;
    setQuery('');
    setSelectedIndex(0);
  }, [open]);

  const caps = activeGuild?.capabilities || user?.capabilities;
  const basePrefix = guildId ? `/g/${guildId}` : '';

  const allEntries = useMemo(() => {
    const entries = [];

    if (guildId) {
      for (const group of NAV_GROUPS) {
        for (const item of group.items) {
          if (!item.allowed(caps, activeGuild)) continue;
          entries.push({
            id: `nav:${item.href || 'overview'}`,
            group: group.label,
            label: item.name,
            hint: group.label,
            keywords: `${item.name} ${group.label} ${item.keywords || ''}`.toLowerCase(),
            icon: item.icon,
            href: `${basePrefix}${item.href || ''}`,
          });
        }
      }
    }

    entries.push({
      id: 'platform:servers',
      group: 'Servers',
      label: 'All Servers & Add Bot',
      hint: 'Server Directory',
      keywords: 'servers directory invite add bot switch',
      icon: ServerStackIcon,
      href: '/servers',
    });

    if (isBotOwner) {
      entries.push({
        id: 'platform:networks',
        group: 'Servers',
        label: 'Community Networks Console',
        hint: 'Owner',
        keywords: 'owner networks linked sister servers',
        icon: GlobeAltIcon,
        href: '/owner/networks',
      });
    }

    for (const g of connectedGuilds) {
      if (g.guild_id === guildId) continue;
      entries.push({
        id: `guild:${g.guild_id}`,
        group: 'Switch Server',
        label: g.name,
        hint: g.network_name || (g.is_primary ? 'Primary' : 'Standalone'),
        keywords: `switch server guild ${g.name} ${g.network_name || ''}`.toLowerCase(),
        icon: ServerStackIcon,
        href: `/g/${g.guild_id}`,
      });
    }

    entries.push(
      {
        id: 'pref:theme',
        group: 'Display & Comfort',
        label:
          resolvedTheme === 'dark'
            ? 'Switch to Light mode'
            : 'Switch to Dark mode',
        hint: 'Appearance',
        keywords: 'theme dark light sunlit twilight daylight paper glare color mode',
        icon: resolvedTheme === 'dark' ? SunIcon : MoonIcon,
        action: (e) => transitionTheme(resolvedTheme === 'dark' ? 'light' : 'dark', e),
      },
      {
        id: 'pref:motion',
        group: 'Display & Comfort',
        label: isCalmMotion ? 'Use Standard Motion' : 'Turn on Calm Motion (reduced movement)',
        hint: isCalmMotion ? 'Currently Calm' : 'Currently Standard',
        keywords: 'calm reduced motion animation stillness sensory',
        icon: isCalmMotion ? SparklesIcon : PauseCircleIcon,
        action: () => toggleCalmMotion(),
      },
      {
        id: 'pref:density',
        group: 'Display & Comfort',
        label:
          density === 'comfortable'
            ? 'Switch to Compact spacing'
            : 'Switch to Comfortable spacing',
        hint: density === 'comfortable' ? 'Currently Comfortable' : 'Currently Compact',
        keywords: 'spacing density compact comfortable breathing room',
        icon: ViewColumnsIcon,
        action: () => toggleDensity(),
      }
    );

    return entries;
  }, [
    guildId,
    caps,
    activeGuild,
    basePrefix,
    isBotOwner,
    connectedGuilds,
    resolvedTheme,
    transitionTheme,
    isCalmMotion,
    toggleCalmMotion,
    density,
    toggleDensity,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allEntries.slice(0, 12);
    const tokens = q.split(/\s+/).filter(Boolean);
    return allEntries.filter((entry) => {
      const haystack = `${entry.label} ${entry.group || ''} ${entry.hint || ''} ${entry.keywords || ''}`.toLowerCase();
      return tokens.every((tok) => haystack.includes(tok));
    });
  }, [allEntries, query]);

  const isTruncatedDefault = !query.trim() && allEntries.length > filtered.length;

  const clampedIndex = filtered.length > 0 ? Math.min(selectedIndex, filtered.length - 1) : 0;
  const activeOptionId =
    filtered.length > 0 ? `${listboxId}-opt-${clampedIndex}` : undefined;

  useEffect(() => {
    if (!open || filtered.length === 0) return;
    optionRefs.current[clampedIndex]?.scrollIntoView?.({ block: 'nearest' });
  }, [open, clampedIndex, filtered.length]);

  const activate = (entry, event = null) => {
    if (!entry) return;
    if (entry.action) {
      onClose();
      entry.action(event);
      return;
    }
    if (entry.href) {
      if (onBeforeNavigate && !onBeforeNavigate(entry.href)) {
        onClose();
        return;
      }
      onClose();
      navigate(entry.href);
    }
  };

  return (
    <ModalPortal>
      <AnimatePresence>
        {open && (
        <div
          className="fixed inset-0 z-[65] flex items-start justify-center px-4 pt-[12vh]"
          role="dialog"
          aria-modal="true"
          aria-label="Quick Jump"
        >
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.18 }}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={onClose}
            aria-hidden="true"
          />
          <motion.div
            ref={panelRef}
            tabIndex={-1}
            initial={{ opacity: 0, y: 10, scale: 0.96 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 6, scale: 0.97 }}
            transition={{ duration: 0.22, ease: [0.22, 1, 0.36, 1] }}
            className="wlm-popover relative z-10 w-full max-w-lg rounded-2xl overflow-hidden focus:outline-none"
          >
            <div className="flex items-center gap-3 px-4 py-3.5 border-b border-line">
              <MagnifyingGlassIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
              <input
                ref={inputRef}
                type="text"
                role="combobox"
                aria-expanded={open}
                aria-controls={listboxId}
                aria-autocomplete="list"
                aria-activedescendant={activeOptionId}
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setSelectedIndex(0);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'ArrowDown') {
                    e.preventDefault();
                    setSelectedIndex((i) => (filtered.length ? (i + 1) % filtered.length : 0));
                  } else if (e.key === 'ArrowUp') {
                    e.preventDefault();
                    setSelectedIndex((i) =>
                      filtered.length ? (i - 1 + filtered.length) % filtered.length : 0
                    );
                  } else if (e.key === 'Enter' && filtered[clampedIndex]) {
                    e.preventDefault();
                    activate(filtered[clampedIndex]);
                  }
                }}
                placeholder="Jump to a page, switch server, or adjust comfort..."
                aria-label="Search pages and settings"
                className="flex-1 bg-transparent border-0 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent rounded-lg px-1"
              />
              <button
                type="button"
                onClick={onClose}
                className="inline-flex items-center justify-center min-h-[36px] min-w-[36px] text-ink-muted hover:text-ink p-2 rounded-lg hover:bg-hover transition-colors"
                aria-label="Close quick jump"
              >
                <XMarkIcon className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div
              id={listboxId}
              role="listbox"
              aria-label="Quick jump results"
              className="max-h-80 overflow-y-auto p-2 space-y-0.5"
            >
              {filtered.length === 0 ? (
                <div className="px-4 py-8 text-center text-sm text-ink-muted">
                  No matching pages or controls for &ldquo;{query}&rdquo;.
                </div>
              ) : (
                filtered.map((entry, idx) => {
                  const Icon = entry.icon;
                  const active = idx === clampedIndex;
                  return (
                    <button
                      key={entry.id}
                      id={`${listboxId}-opt-${idx}`}
                      ref={(el) => {
                        optionRefs.current[idx] = el;
                      }}
                      type="button"
                      role="option"
                      aria-selected={active}
                      tabIndex={-1}
                      onMouseEnter={() => setSelectedIndex(idx)}
                      onClick={(e) => activate(entry, e)}
                      className={`relative w-full flex items-center justify-between gap-3 rounded-xl px-3 py-2.5 text-left text-sm transition-colors ${
                        active ? 'text-accent-ink' : 'text-ink-secondary hover:text-ink'
                      }`}
                    >
                      {active && (
                        <motion.span
                          layoutId="wlm-quickjump-highlight"
                          transition={HIGHLIGHT_SPRING}
                          className="absolute inset-0 rounded-xl bg-accent-soft border border-accent-border/70"
                          aria-hidden="true"
                        />
                      )}
                      <span className="relative z-10 flex items-center gap-2.5 min-w-0">
                        <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="font-medium truncate">{entry.label}</span>
                      </span>
                      <span className="relative z-10 text-[11px] text-ink-muted shrink-0">
                        {entry.hint}
                      </span>
                    </button>
                  );
                })
              )}
            </div>

            <div className="px-4 py-2.5 border-t border-line bg-inset flex items-center justify-between gap-2 text-[11px] text-ink-muted">
              <span>
                {isTruncatedDefault
                  ? `Showing ${filtered.length} of ${allEntries.length} · Type to filter all`
                  : 'Use ↑ ↓ and Enter to jump'}
              </span>
              <span>Esc to close</span>
            </div>
          </motion.div>
        </div>
      )}
      </AnimatePresence>
    </ModalPortal>
  );
}
