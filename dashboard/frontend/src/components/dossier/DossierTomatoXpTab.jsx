import React, { useCallback, useEffect, useState } from 'react';
import { GlobeAltIcon } from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';
import ConfirmDialog from '../ConfirmDialog';
import { xpSourceBadge } from '../../utils/xp';

const PLAY_MODE_LABELS = {
  full: { label: '🍅 Full Game', classes: 'bg-clay-bg text-clay-ink border-clay-border' },
  basil_only: { label: '🌿 Basil Only', classes: 'bg-sage-bg text-sage-ink border-sage-border' },
  opted_out: { label: '🛡️ Opted Out', classes: 'bg-inset text-ink-secondary border-line' },
};

export function DossierTomatoXpTab({ dossier, userId, displayName, activeGuild = null, onSuccess }) {
  const toast = useToast();
  const perms = dossier.actor_permissions || {};
  const tomato = dossier.tomato;
  const inventory = tomato?.inventory || [];
  const tomatoShared = Boolean(activeGuild?.share_tomato_economy);
  const tomatoNetworkName = activeGuild?.network_name || 'Community Network';

  const [busy, setBusy] = useState(false);

  // Item grant/adjust form
  const [itemName, setItemName] = useState('Regular Tomato');
  const [itemMode, setItemMode] = useState('add');
  const [itemQty, setItemQty] = useState('5');
  const [bypassCap, setBypassCap] = useState(false);
  const [itemReason, setItemReason] = useState('');
  const [itemDm, setItemDm] = useState(false);

  // Coin adjust form
  const [coinMode, setCoinMode] = useState('add');
  const [coinAmount, setCoinAmount] = useState('100');
  const [coinReason, setCoinReason] = useState('');
  const [coinDm, setCoinDm] = useState(false);

  // Bonus lootboxes form
  const [boxCount, setBoxCount] = useState('3');
  const [boxReason, setBoxReason] = useState('');
  const [boxDm, setBoxDm] = useState(false);
  const [lastPulls, setLastPulls] = useState(null);

  // Support controls
  const [playMode, setPlayMode] = useState(tomato?.play_mode || 'full');
  const [restoreStreak, setRestoreStreak] = useState('');

  // XP form
  const [xpAction, setXpAction] = useState('add');
  const [xpAmount, setXpAmount] = useState('100');
  const [xpReason, setXpReason] = useState('');

  // Destructive reset confirmations
  const [confirmResetCoins, setConfirmResetCoins] = useState(false);
  const [confirmResetXp, setConfirmResetXp] = useState(false);

  // Member XP ledger & UTC daily cap insights
  const [xpDetail, setXpDetail] = useState(null);
  const [xpDetailLoading, setXpDetailLoading] = useState(false);
  const [xpDetailError, setXpDetailError] = useState(null);
  const xpDetailGuard = useAbortableRequest();

  const loadXpDetail = useCallback(async () => {
    if (!userId) return;
    const { signal, isCurrent } = xpDetailGuard.begin();
    setXpDetailLoading(true);
    setXpDetailError(null);
    try {
      const res = await apiFetch(`/api/xp/members/${encodeURIComponent(userId)}?limit=12`, {
        signal,
      });
      if (!isCurrent()) return;
      setXpDetail(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setXpDetailError(err.message);
    } finally {
      if (isCurrent()) setXpDetailLoading(false);
    }
  }, [userId, xpDetailGuard]);

  useEffect(() => {
    loadXpDetail();
  }, [loadXpDetail, dossier.xp]);

  const runTomatoAction = async (action, reason, dmUser, onDone) => {
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/tomato`, {
        method: 'POST',
        body: JSON.stringify({
          action,
          reason: reason?.trim() || undefined,
          dm_user: Boolean(dmUser),
        }),
      });
      toast.success(res.summary + (res.dm_sent ? ' (DM sent)' : ''));
      onDone?.(res);
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleAdjustItem = (e) => {
    e.preventDefault();
    runTomatoAction(
      {
        type: 'adjust_item',
        item_name: itemName,
        mode: itemMode,
        quantity: Number(itemQty),
        bypass_cap: bypassCap,
      },
      itemReason,
      itemDm,
      () => setItemReason('')
    );
  };

  const executeAdjustCoins = () =>
    runTomatoAction(
      {
        type: 'adjust_coins',
        mode: coinMode,
        amount: coinMode === 'reset' ? undefined : Number(coinAmount),
      },
      coinReason,
      coinDm,
      () => {
        setCoinReason('');
        setConfirmResetCoins(false);
      }
    );

  const handleAdjustCoins = (e) => {
    e.preventDefault();
    if (coinMode === 'reset') {
      setConfirmResetCoins(true);
      return;
    }
    executeAdjustCoins();
  };

  const handleDropLootboxes = (e) => {
    e.preventDefault();
    runTomatoAction(
      { type: 'grant_lootboxes', count: Number(boxCount) },
      boxReason,
      boxDm,
      (res) => {
        setLastPulls(res.rolled_items || []);
        setBoxReason('');
      }
    );
  };

  const handleToggleSplat = (splatted) => {
    runTomatoAction({ type: 'set_splatted', splatted }, '', false);
  };

  const handleSetPlayMode = () => {
    runTomatoAction({ type: 'set_play_mode', mode: playMode }, '', false);
  };

  const handleResetDaily = (e) => {
    e.preventDefault();
    const parsedStreak = restoreStreak.trim() === '' ? undefined : Number(restoreStreak);
    runTomatoAction(
      { type: 'reset_daily', restore_streak: parsedStreak },
      '',
      false,
      () => setRestoreStreak('')
    );
  };

  const executeSaveXp = async () => {
    try {
      setBusy(true);
      const body = {
        action: xpAction,
        reason: xpReason.trim() || undefined,
      };
      if (xpAction !== 'reset') body.amount = Number(xpAmount);
      const res = await apiFetch(`/api/community/xp/${encodeURIComponent(userId)}`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(
        `Updated ${displayName}: ${res.old_xp.toLocaleString()} XP (Lv ${res.old_level}) → ${res.new_xp.toLocaleString()} XP (Lv ${res.new_level}).`
      );
      setXpReason('');
      setConfirmResetXp(false);
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleSaveXp = (e) => {
    e.preventDefault();
    if (xpAction === 'reset') {
      setConfirmResetXp(true);
      return;
    }
    const parsedXp = Number(xpAmount);
    if (
      xpAmount === '' ||
      !Number.isInteger(parsedXp) ||
      (xpAction === 'add' && parsedXp === 0) ||
      (xpAction === 'set' && parsedXp < 0)
    ) {
      toast.error('Please enter a valid whole number XP amount.');
      return;
    }
    executeSaveXp();
  };

  const modeBadge = PLAY_MODE_LABELS[tomato?.play_mode] || PLAY_MODE_LABELS.full;

  return (
    <div className="space-y-5">
      {/* Tomato Snapshot */}
      <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            Tomato Game Profile &amp; Bag
          </h3>
          <div className="flex flex-wrap items-center gap-1.5">
            {tomatoShared && (
              <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium border bg-accent-soft text-accent-ink border-accent-border">
                <GlobeAltIcon className="h-3 w-3" aria-hidden="true" />
                Shared across {tomatoNetworkName}
              </span>
            )}
            <span className={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${modeBadge.classes}`}>
              {modeBadge.label}
            </span>
          </div>
        </div>

        {tomatoShared && (
          <p className="text-[11px] text-accent-ink bg-accent-soft/60 border border-accent-border rounded-lg px-2.5 py-1.5">
            Tomato coins, inventory items, and play mode are shared across all linked servers in{' '}
            <strong className="font-semibold text-ink">{tomatoNetworkName}</strong>. Server XP below remains isolated to this server.
          </p>
        )}

        <div className="grid grid-cols-3 divide-x divide-line rounded-xl border border-line bg-card overflow-hidden text-xs">
          <div className="p-2.5">
            <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
              Tomato Coins
            </p>
            <p className="font-display font-mono tabular-nums text-base font-bold text-ochre-ink mt-0.5">
              {formatNumber(tomato?.coins ?? 0)}c
            </p>
          </div>
          <div className="p-2.5">
            <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
              Daily Streak
            </p>
            <p className="font-display font-mono tabular-nums text-base font-bold text-ink mt-0.5">
              {tomato?.effective_daily_streak ?? 0}d
            </p>
            <p className="font-mono tabular-nums text-[10px] text-ink-muted">
              Best {tomato?.best_daily_streak ?? 0}d
            </p>
          </div>
          <div className="p-2.5">
            <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
              Golden Pity
            </p>
            <p className="font-display font-mono tabular-nums text-base font-bold text-sunbeam-ink mt-0.5">
              {tomato?.lootbox_pity ?? 0}/{tomato?.golden_pity_threshold ?? 15}
            </p>
            <p className="font-mono tabular-nums text-[10px] text-ink-muted">
              {tomato?.duels_won ?? 0}W / {tomato?.duels_lost ?? 0}L duels
            </p>
          </div>
        </div>

        {tomato?.splatted_until && (
          <div className="rounded-lg bg-clay-bg border border-clay-border px-3 py-2 text-xs text-clay-ink flex items-center justify-between">
            <span>
              🍅 Currently Splatted · expires <TimeDisplay value={tomato.splatted_until} />
            </span>
          </div>
        )}

        <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
          {inventory.map((it) => (
            <div
              key={it.item_name}
              className="flex items-center justify-between rounded-lg bg-card border border-line px-2.5 py-1.5 text-xs"
            >
              <span className="text-ink-secondary truncate">
                {it.emoji} {it.item_name.replace(' Tomato', '')}
              </span>
              <span
                className={`font-mono tabular-nums font-bold ml-1 ${
                  it.quantity > 0 ? 'text-ink' : 'text-ink-muted'
                }`}
              >
                ×{formatNumber(it.quantity)}
              </span>
            </div>
          ))}
        </div>
      </section>

      {perms.can_manage_tomato ? (
        <>
          {/* Give / Adjust Tomatoes & Items */}
          <form
            onSubmit={handleAdjustItem}
            className="rounded-xl bg-inset/45 border border-line p-4 space-y-3"
          >
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Give or Adjust Tomatoes &amp; Items
            </h4>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <select
                value={itemName}
                onChange={(e) => setItemName(e.target.value)}
                aria-label="Tomato item"
                className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
              >
                {inventory.map((it) => (
                  <option key={it.item_name} value={it.item_name}>
                    {it.emoji} {it.item_name} (has {it.quantity})
                  </option>
                ))}
              </select>
              <div className="flex gap-1.5">
                {[
                  { id: 'add', label: 'Add' },
                  { id: 'remove', label: 'Remove' },
                  { id: 'set', label: 'Set' },
                ].map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    aria-pressed={itemMode === m.id}
                    onClick={() => setItemMode(m.id)}
                    className={`wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-medium border transition-colors ${
                      itemMode === m.id
                        ? 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                        : 'bg-card border-line text-ink-muted hover:text-ink hover:bg-hover'
                    }`}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
            </div>
            <div className="flex gap-2">
              <input
                type="number"
                required
                step="1"
                min={itemMode === 'set' ? 0 : 1}
                max={10000}
                value={itemQty}
                onChange={(e) => setItemQty(e.target.value)}
                aria-label="Item quantity"
                className="w-28 rounded-lg bg-card border border-line px-3 py-1.5 font-mono tabular-nums text-sm text-ink"
              />
              <input
                type="text"
                aria-label="Tomato inventory adjustment reason"
                maxLength={250}
                value={itemReason}
                onChange={(e) => setItemReason(e.target.value)}
                placeholder="Reason (optional)"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>
            {itemName === 'Tomato Umbrella' && (
              <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                <input
                  type="checkbox"
                  checked={bypassCap}
                  onChange={(e) => setBypassCap(e.target.checked)}
                  className="rounded border-line-strong bg-card accent-accent"
                />
                Override normal 3-umbrella inventory cap
              </label>
            )}
            <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={itemDm}
                onChange={(e) => setItemDm(e.target.checked)}
                className="rounded border-line-strong bg-card accent-ochre-fill"
              />
              Send a friendly gift DM to {displayName}
            </label>
            <button
              type="submit"
              disabled={busy || itemQty === ''}
              className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
            >
              {busy ? 'Updating Bag...' : 'Update Tomato Inventory'}
            </button>
          </form>

          {/* Adjust Tomato Coins */}
          <form
            onSubmit={handleAdjustCoins}
            className="rounded-xl bg-inset/45 border border-line p-4 space-y-3"
          >
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Adjust Tomato Coins
            </h4>
            <div className="flex gap-2">
              {[
                { id: 'add', label: 'Add / Deduct' },
                { id: 'set', label: 'Set Exact' },
                { id: 'reset', label: 'Reset to 0' },
              ].map((m) => (
                <button
                  key={m.id}
                  type="button"
                  aria-pressed={coinMode === m.id}
                  onClick={() => setCoinMode(m.id)}
                  className={`wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-medium border transition-colors ${
                    coinMode === m.id
                      ? 'bg-ochre-bg border-ochre-border text-ochre-ink font-semibold'
                      : 'bg-card border-line text-ink-muted hover:text-ink hover:bg-hover'
                  }`}
                >
                  {m.label}
                </button>
              ))}
            </div>
            <div className="flex gap-2">
              {coinMode !== 'reset' && (
                <input
                  type="number"
                  required
                  step="1"
                  min={coinMode === 'set' ? 0 : undefined}
                  value={coinAmount}
                  onChange={(e) => setCoinAmount(e.target.value)}
                  placeholder={coinMode === 'add' ? 'e.g. 250 or -50' : 'Exact coins'}
                  aria-label="Coin amount"
                  className="w-36 rounded-lg bg-card border border-line px-3 py-1.5 font-mono tabular-nums text-sm text-ink placeholder:text-ink-muted"
                />
              )}
              <input
                type="text"
                aria-label="Tomato coins adjustment reason"
                maxLength={250}
                value={coinReason}
                onChange={(e) => setCoinReason(e.target.value)}
                placeholder="Reason (optional)"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>
            <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={coinDm}
                onChange={(e) => setCoinDm(e.target.checked)}
                className="rounded border-line-strong bg-card accent-ochre-fill"
              />
              Send a gift DM notice
            </label>
            <button
              type="submit"
              disabled={
                busy ||
                (coinMode !== 'reset' &&
                  (coinAmount === '' ||
                    (coinMode === 'add' && Number(coinAmount) === 0) ||
                    (coinMode === 'set' && Number(coinAmount) < 0)))
              }
              className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-50"
            >
              {busy ? 'Saving Coins...' : coinMode === 'reset' ? 'Reset Coins to 0...' : 'Save Tomato Coins'}
            </button>
          </form>

          {/* Drop Bonus Lootboxes */}
          <form
            onSubmit={handleDropLootboxes}
            className="rounded-xl bg-inset/45 border border-line p-4 space-y-3"
          >
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Drop Bonus Lootboxes (With Golden Pity)
            </h4>
            <div className="flex gap-2">
              <input
                type="number"
                required
                step="1"
                min={1}
                max={25}
                value={boxCount}
                onChange={(e) => setBoxCount(e.target.value)}
                aria-label="Lootbox count"
                className="w-24 rounded-lg bg-card border border-line px-3 py-1.5 font-mono tabular-nums text-sm text-ink"
              />
              <input
                type="text"
                aria-label="Lootbox drop reward note"
                maxLength={250}
                value={boxReason}
                onChange={(e) => setBoxReason(e.target.value)}
                placeholder="Event / reward note (optional)"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>
            <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={boxDm}
                onChange={(e) => setBoxDm(e.target.checked)}
                className="rounded border-line-strong bg-card accent-accent"
              />
              DM {displayName} with what they pulled
            </label>
            <button
              type="submit"
              disabled={busy || !Number(boxCount)}
              className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
            >
              {busy ? 'Rolling Lootboxes...' : `Drop ${boxCount || 0} Free Lootbox(es)`}
            </button>
            {lastPulls && lastPulls.length > 0 && (
              <div className="rounded-xl bg-accent-soft/60 border border-accent-border p-3 text-xs text-ink">
                <p className="font-semibold text-accent-ink mb-1.5">Latest Drop Pulls:</p>
                <div className="flex flex-wrap gap-1.5">
                  {lastPulls.map((p) => (
                    <span
                      key={p.item_name}
                      className={`px-2 py-0.5 rounded-full border font-mono tabular-nums ${
                        p.item_name === 'Golden Tomato'
                          ? 'bg-sunbeam-bg border-ochre-border text-sunbeam-ink font-semibold'
                          : 'bg-card border-line text-ink-secondary'
                      }`}
                    >
                      {p.emoji} {p.quantity}× {p.item_name}
                    </span>
                  ))}
                </div>
              </div>
            )}
          </form>

          {/* Player Support Controls */}
          <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Tomato Support Controls
            </h4>
            <div className="flex flex-wrap gap-2">
              {tomato?.splatted_until ? (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => handleToggleSplat(false)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-bg hover:opacity-90 text-sage-ink border border-sage-border"
                >
                  🧽 Clear Splatted Early
                </button>
              ) : (
                <button
                  type="button"
                  disabled={busy || !dossier.in_guild}
                  onClick={() => handleToggleSplat(true)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-40"
                >
                  🍅 Apply 30m Splatted
                </button>
              )}
            </div>

            <div className="flex gap-2">
              <select
                value={playMode}
                onChange={(e) => setPlayMode(e.target.value)}
                aria-label="Tomato play mode"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink"
              >
                <option value="full">🍅 Full Tomato Game</option>
                <option value="basil_only">🌿 Basil Only (Cozy Mode)</option>
                <option value="opted_out">🛡️ Opted Out</option>
              </select>
              <button
                type="button"
                disabled={busy || playMode === tomato?.play_mode}
                onClick={handleSetPlayMode}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                Save Mode
              </button>
            </div>

            <form onSubmit={handleResetDaily} className="flex gap-2">
              <input
                type="number"
                step="1"
                min={0}
                max={3650}
                value={restoreStreak}
                onChange={(e) => setRestoreStreak(e.target.value)}
                placeholder="Restore streak days (optional)"
                aria-label="Restore daily streak"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 font-mono tabular-nums text-xs text-ink placeholder:text-ink-muted"
              />
              <button
                type="submit"
                disabled={busy}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover border border-line text-ink disabled:opacity-40"
              >
                Reset /daily
              </button>
            </form>
          </section>
        </>
      ) : (
        <div className="rounded-xl bg-inset/60 border border-line p-3 text-xs text-ink-muted">
          Only Server Admins can grant Tomato Game coins, items, or lootboxes.
        </div>
      )}

      {/* XP Engine Insights, UTC Daily Caps & Immutable Ledger */}
      <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-accent-ink">
            XP Engine Insights &amp; Audit Ledger
          </h3>
          {xpDetail && (
            <span className="px-2 py-0.5 rounded-full font-mono tabular-nums text-[11px] font-medium border bg-accent-soft text-accent-ink border-accent-border">
              ⚡ {Number(xpDetail.active_multiplier ?? 1).toFixed(2)}× Role Multiplier
            </span>
          )}
        </div>

        {xpDetailError && (
          <div
            role="alert"
            className="rounded-lg bg-clay-bg border border-clay-border px-3 py-2 text-xs text-clay-ink"
          >
            Couldn&apos;t load XP ledger details: {xpDetailError}
          </div>
        )}

        {xpDetailLoading && !xpDetail ? (
          <p className="text-xs text-ink-muted">Loading member XP caps &amp; ledger...</p>
        ) : xpDetail ? (
          <div className="space-y-3">
            <div className="grid grid-cols-3 divide-x divide-line rounded-xl border border-line bg-card overflow-hidden text-xs">
              <div className="p-2.5">
                <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
                  All-Time Rank
                </p>
                <p className="font-display font-mono tabular-nums text-sm font-bold text-ink mt-0.5">
                  {xpDetail.rank ? `#${formatNumber(xpDetail.rank)}` : 'Unranked'}
                </p>
                <p className="font-mono tabular-nums text-[10px] text-ink-muted">
                  Lv {xpDetail.level} · {formatNumber(xpDetail.xp)} XP
                </p>
              </div>
              <div className="p-2.5">
                <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
                  Last 7 Days
                </p>
                <p className="font-display font-mono tabular-nums text-sm font-bold text-sage-ink mt-0.5">
                  +{formatNumber(xpDetail.period_xp_7d)} XP
                </p>
                <p className="font-mono tabular-nums text-[10px] text-ink-muted">
                  {xpDetail.rank_7d ? `Rank #${formatNumber(xpDetail.rank_7d)}` : 'No 7d rank'}
                </p>
              </div>
              <div className="p-2.5">
                <p className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted">
                  Last 30 Days
                </p>
                <p className="font-display font-mono tabular-nums text-sm font-bold text-accent-ink mt-0.5">
                  +{formatNumber(xpDetail.period_xp_30d)} XP
                </p>
                <p className="font-mono tabular-nums text-[10px] text-ink-muted">
                  {xpDetail.rank_30d ? `Rank #${formatNumber(xpDetail.rank_30d)}` : 'No 30d rank'}
                </p>
              </div>
            </div>

            {xpDetail.daily_usage && (
              <div className="space-y-1.5">
                <p className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  UTC Daily Cap Usage ({xpDetail.daily_usage.utc_date})
                </p>
                <div className="grid grid-cols-2 gap-2 text-xs">
                  {[
                    {
                      label: 'Message',
                      used: xpDetail.daily_usage.message_used,
                      cap: xpDetail.daily_usage.message_cap,
                      bar: 'bg-accent',
                    },
                    {
                      label: 'Voice',
                      used: xpDetail.daily_usage.voice_used,
                      cap: xpDetail.daily_usage.voice_cap,
                      bar: 'bg-sage-fill',
                    },
                    {
                      label: 'Reaction',
                      used: xpDetail.daily_usage.reaction_used,
                      cap: xpDetail.daily_usage.reaction_cap,
                      bar: 'bg-ochre-fill',
                    },
                    {
                      label: 'Admin Award',
                      used: xpDetail.daily_usage.admin_used,
                      cap: xpDetail.daily_usage.admin_cap,
                      bar: 'bg-sky-ink',
                    },
                  ].map((item) => {
                    const pct =
                      item.cap > 0 ? Math.min(100, Math.round((item.used / item.cap) * 100)) : 0;
                    return (
                      <div
                        key={item.label}
                        className="rounded-lg bg-card border border-line p-2 space-y-1"
                      >
                        <div className="flex items-center justify-between text-[11px]">
                          <span className="text-ink-secondary">{item.label}</span>
                          <span className="font-mono tabular-nums text-ink-muted">
                            {formatNumber(item.used)} / {item.cap > 0 ? formatNumber(item.cap) : '∞'}
                          </span>
                        </div>
                        {item.cap > 0 && (
                          <div className="h-1.5 rounded-full bg-inset overflow-hidden">
                            <div
                              className={`h-full rounded-full ${item.bar}`}
                              style={{ width: `${pct}%` }}
                            />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            <div className="space-y-1.5">
              <div className="flex items-center justify-between font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                <span>Recent Immutable XP Ledger</span>
                <span className="tabular-nums">
                  {formatNumber(xpDetail.total_ledger_entries || 0)} total
                </span>
              </div>
              {xpDetail.ledger?.length ? (
                <div className="max-h-48 overflow-y-auto divide-y divide-line rounded-xl border border-line bg-card">
                  {xpDetail.ledger.map((row) => {
                    const badge = xpSourceBadge(row.source);
                    const positive = row.amount >= 0;
                    return (
                      <div
                        key={row.id}
                        className="px-3 py-2 flex items-center justify-between gap-2 text-xs"
                      >
                        <div className="min-w-0 flex items-center gap-1.5">
                          <span
                            className={`px-1.5 py-0.5 rounded text-[10px] font-medium border shrink-0 ${badge.classes}`}
                          >
                            {badge.label}
                          </span>
                          <span className="text-ink-secondary truncate" title={row.reason}>
                            {row.reason || 'No note'}
                          </span>
                        </div>
                        <div className="text-right shrink-0">
                          <p
                            className={`font-mono tabular-nums font-semibold ${
                              positive ? 'text-sage-ink' : 'text-clay-ink'
                            }`}
                          >
                            {positive ? `+${formatNumber(row.amount)}` : formatNumber(row.amount)} XP
                          </p>
                          <p className="text-[10px] text-ink-muted">
                            <TimeDisplay value={row.created_at} />
                          </p>
                        </div>
                      </div>
                    );
                  })}
                </div>
              ) : (
                <p className="text-xs text-ink-muted">No ledger entries recorded yet.</p>
              )}
            </div>
          </div>
        ) : null}
      </section>

      {/* Server XP Adjustment */}
      {perms.can_manage_xp && (
        <form
          onSubmit={handleSaveXp}
          className="rounded-xl bg-inset/45 border border-accent-border p-4 space-y-3"
        >
          <div className="flex items-center justify-between">
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-accent-ink">
              Adjust Server XP (
              <span className="tabular-nums">
                Lv {dossier.level} · {formatNumber(dossier.xp)} XP
              </span>
              )
            </h4>
          </div>
          <div className="flex gap-2">
            {[
              { id: 'add', label: 'Add / Remove' },
              { id: 'set', label: 'Set Exact XP' },
              { id: 'reset', label: 'Reset to 0' },
            ].map((opt) => (
              <button
                key={opt.id}
                type="button"
                aria-pressed={xpAction === opt.id}
                onClick={() => setXpAction(opt.id)}
                className={`wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-medium border transition-colors ${
                  xpAction === opt.id
                    ? 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                    : 'bg-card border-line text-ink-muted hover:text-ink hover:bg-hover'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
          {xpAction !== 'reset' && (
            <input
              type="number"
              required
              step="1"
              min={xpAction === 'set' ? 0 : undefined}
              aria-label="XP amount"
              value={xpAmount}
              onChange={(e) => setXpAmount(e.target.value)}
              placeholder={xpAction === 'add' ? 'Amount (e.g. 250 or -100)' : 'Exact total XP'}
              className="w-full rounded-lg bg-card border border-line px-3 py-1.5 font-mono tabular-nums text-sm text-ink placeholder:text-ink-muted"
            />
          )}
          <input
            type="text"
            maxLength={200}
            aria-label="XP adjustment reason"
            value={xpReason}
            onChange={(e) => setXpReason(e.target.value)}
            placeholder="Reason for the audit log (optional)"
            className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
          />
          <button
            type="submit"
            disabled={
              busy ||
              (xpAction !== 'reset' &&
                (xpAmount === '' ||
                  !Number.isInteger(Number(xpAmount)) ||
                  (xpAction === 'add' && Number(xpAmount) === 0) ||
                  (xpAction === 'set' && Number(xpAmount) < 0)))
            }
            className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
          >
            {busy ? 'Saving XP...' : xpAction === 'reset' ? 'Reset XP to 0...' : 'Save XP Change'}
          </button>
        </form>
      )}

      <ConfirmDialog
        open={confirmResetCoins}
        variant="danger"
        title={`Reset Tomato Coins for ${displayName}?`}
        description={`This will reset ${displayName}'s Tomato Coin balance from ${formatNumber(tomato?.coins ?? 0)}c to 0c and log the change.`}
        confirmLabel="Reset Coins to 0"
        busy={busy}
        onConfirm={executeAdjustCoins}
        onCancel={() => setConfirmResetCoins(false)}
      />

      <ConfirmDialog
        open={confirmResetXp}
        variant="danger"
        title={`Reset Server XP for ${displayName}?`}
        description={`This will reset ${displayName}'s Server XP from ${formatNumber(dossier.xp)} XP (Level ${dossier.level}) to 0 XP and log the change.`}
        confirmLabel="Reset XP to 0"
        busy={busy}
        onConfirm={executeSaveXp}
        onCancel={() => setConfirmResetXp(false)}
      />
    </div>
  );
}
