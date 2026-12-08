import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ChartBarIcon,
  CheckIcon,
  ClipboardDocumentCheckIcon,
  PaperAirplaneIcon,
  PencilSquareIcon,
  PlusIcon,
  TagIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';

export default function OnboardingRolesCensusTab({ isAdmin }) {
  const toast = useToast();
  const { channels, roles } = useGuildMetadata();
  const [section, setSection] = useState('roles'); // 'roles' | 'census'
  const [loading, setLoading] = useState(true);

  // Self-roles state
  const [roleGroups, setRoleGroups] = useState([]);
  const [newGroupName, setNewGroupName] = useState('');
  const [newGroupDesc, setNewGroupDesc] = useState('');
  const [newGroupMode, setNewGroupMode] = useState('multi');
  const [newGroupMax, setNewGroupMax] = useState(10);
  const [rolesPanelChannel, setRolesPanelChannel] = useState('');
  const [rolesPanelTitle, setRolesPanelTitle] = useState('');
  const [optionDrafts, setOptionDrafts] = useState({}); // { [groupId]: { role_id, label, description, emoji } }

  // Census state
  const [censusData, setCensusData] = useState(null);
  const [censusEnabled, setCensusEnabled] = useState(false);
  const [censusInDm, setCensusInDm] = useState(true);
  const [censusIntro, setCensusIntro] = useState('');
  const [censusPanelChannel, setCensusPanelChannel] = useState('');
  const [newCatName, setNewCatName] = useState('');
  const [newCatPrompt, setNewCatPrompt] = useState('');
  const [newCatMode, setNewCatMode] = useState('single');
  const [newCatMax, setNewCatMax] = useState(1);
  const [censusOptionDrafts, setCensusOptionDrafts] = useState({}); // { [catId]: { label, description, emoji, role_id } }

  const [busyKey, setBusyKey] = useState(null);
  const [confirmDelete, setConfirmDelete] = useState(null);
  const [editingGroup, setEditingGroup] = useState(null);
  const [editingRoleOpt, setEditingRoleOpt] = useState(null);
  const [editingCategory, setEditingCategory] = useState(null);
  const [editingCensusOpt, setEditingCensusOpt] = useState(null);
  const loadGuard = useAbortableRequest();

  const safeRoles = useMemo(
    () => (roles || []).filter((r) => !r.managed && r.cosmetic_eligible !== false),
    [roles]
  );
  const roleNameMap = useMemo(() => {
    const map = new Map();
    for (const r of roles || []) map.set(r.id, r.name);
    return map;
  }, [roles]);
  const textChannels = useMemo(
    () => (channels || []).filter((c) => c.kind === 'text' || c.kind === 'news'),
    [channels]
  );

  const loadAll = useCallback(async () => {
    const { signal, isCurrent } = loadGuard.begin();
    try {
      setLoading(true);
      const [rolesRes, censusRes] = await Promise.all([
        apiFetch('/api/onboarding/self-roles', { signal }),
        apiFetch('/api/onboarding/census', { signal }),
      ]);
      if (!isCurrent()) return;
      setRoleGroups(rolesRes.groups || []);
      setCensusData(censusRes);
      if (censusRes?.settings) {
        setCensusEnabled(Boolean(censusRes.settings.enabled));
        setCensusInDm(Boolean(censusRes.settings.prompt_in_welcome_dm));
        setCensusIntro(censusRes.settings.intro_text || '');
      }
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message);
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [toast, loadGuard]);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  // --- Self-Roles handlers ---
  const handleCreateGroup = async (e) => {
    e.preventDefault();
    if (!newGroupName.trim()) return;
    try {
      setBusyKey('create-group');
      await apiFetch('/api/onboarding/self-roles/groups', {
        method: 'POST',
        body: JSON.stringify({
          name: newGroupName.trim(),
          description: newGroupDesc.trim(),
          selection_mode: newGroupMode,
          max_selections: newGroupMode === 'single' ? 1 : Number(newGroupMax) || 10,
          is_enabled: true,
        }),
      });
      setNewGroupName('');
      setNewGroupDesc('');
      toast.success('Created self-role group.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleToggleGroup = async (group) => {
    try {
      setBusyKey(`toggle-group-${group.id}`);
      await apiFetch(`/api/onboarding/self-roles/groups/${group.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          name: group.name,
          description: group.description,
          selection_mode: group.selection_mode,
          max_selections: group.max_selections,
          sort_order: group.sort_order,
          is_enabled: !group.is_enabled,
        }),
      });
      toast.success(`${group.is_enabled ? 'Disabled' : 'Enabled'} "${group.name}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSaveGroupEdit = async (e) => {
    e.preventDefault();
    if (!editingGroup || !editingGroup.name.trim()) return;
    try {
      setBusyKey(`edit-group-${editingGroup.id}`);
      await apiFetch(`/api/onboarding/self-roles/groups/${editingGroup.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          name: editingGroup.name.trim(),
          description: (editingGroup.description || '').trim(),
          selection_mode: editingGroup.selection_mode,
          max_selections:
            editingGroup.selection_mode === 'single'
              ? 1
              : Math.max(1, Math.min(25, Number(editingGroup.max_selections) || 10)),
          sort_order: Number(editingGroup.sort_order) || 0,
          is_enabled: Boolean(editingGroup.is_enabled),
        }),
      });
      setEditingGroup(null);
      toast.success('Updated self-role group.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSaveRoleOptEdit = async (e) => {
    e.preventDefault();
    if (!editingRoleOpt) return;
    if (!editingRoleOpt.role_id) {
      toast.error('Select a Discord role first.');
      return;
    }
    const label = (editingRoleOpt.label || roleNameMap.get(editingRoleOpt.role_id) || '').trim();
    if (!label) {
      toast.error('Enter a display label for this option.');
      return;
    }
    try {
      setBusyKey(`edit-opt-${editingRoleOpt.id}`);
      await apiFetch(`/api/onboarding/self-roles/options/${editingRoleOpt.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          role_id: editingRoleOpt.role_id,
          label,
          description: (editingRoleOpt.description || '').trim(),
          emoji: (editingRoleOpt.emoji || '').trim() || null,
          sort_order: Number(editingRoleOpt.sort_order) || 0,
        }),
      });
      setEditingRoleOpt(null);
      toast.success(`Updated role option "${label}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleDeleteGroup = async (group) => {
    try {
      setBusyKey(`del-group-${group.id}`);
      await apiFetch(`/api/onboarding/self-roles/groups/${group.id}`, { method: 'DELETE' });
      toast.info(`Deleted role group "${group.name}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleAddRoleOption = async (e, groupId) => {
    e.preventDefault();
    const draft = optionDrafts[groupId] || {};
    if (!draft.role_id) {
      toast.error('Select a Discord role first.');
      return;
    }
    const label = (draft.label || roleNameMap.get(draft.role_id) || '').trim();
    if (!label) {
      toast.error('Enter a display label for this option.');
      return;
    }
    try {
      setBusyKey(`add-opt-${groupId}`);
      await apiFetch(`/api/onboarding/self-roles/groups/${groupId}/options`, {
        method: 'POST',
        body: JSON.stringify({
          role_id: draft.role_id,
          label,
          description: (draft.description || '').trim(),
          emoji: (draft.emoji || '').trim() || null,
        }),
      });
      setOptionDrafts((prev) => ({
        ...prev,
        [groupId]: { role_id: '', label: '', description: '', emoji: '' },
      }));
      toast.success(`Added "${label}" to self-role group.`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleDeleteRoleOption = async (optionId) => {
    try {
      setBusyKey(`del-opt-${optionId}`);
      await apiFetch(`/api/onboarding/self-roles/options/${optionId}`, { method: 'DELETE' });
      toast.info('Removed role option.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handlePostRolesPanel = async () => {
    if (!rolesPanelChannel) {
      toast.error('Pick a channel first.');
      return;
    }
    try {
      setBusyKey('post-roles-panel');
      const res = await apiFetch('/api/actions/setup-roles-panel', {
        method: 'POST',
        body: JSON.stringify({
          channel_id: rolesPanelChannel,
          title: rolesPanelTitle.trim() || null,
        }),
      });
      toast.success(res.message || 'Posted role picker panel!');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  // --- Census handlers ---
  const handleSaveCensusSettings = async (e) => {
    e.preventDefault();
    try {
      setBusyKey('save-census-settings');
      await apiFetch('/api/onboarding/census/settings', {
        method: 'PUT',
        body: JSON.stringify({
          enabled: censusEnabled,
          prompt_in_welcome_dm: censusInDm,
          intro_text: censusIntro.trim(),
        }),
      });
      toast.success('Saved Onboarding Census settings.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleCreateCategory = async (e) => {
    e.preventDefault();
    if (!newCatName.trim()) return;
    try {
      setBusyKey('create-cat');
      await apiFetch('/api/onboarding/census/categories', {
        method: 'POST',
        body: JSON.stringify({
          name: newCatName.trim(),
          prompt: newCatPrompt.trim(),
          selection_mode: newCatMode,
          max_selections: newCatMode === 'single' ? 1 : Number(newCatMax) || 5,
          is_enabled: true,
        }),
      });
      setNewCatName('');
      setNewCatPrompt('');
      toast.success('Created Census category.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleToggleCategory = async (cat) => {
    try {
      setBusyKey(`toggle-cat-${cat.id}`);
      await apiFetch(`/api/onboarding/census/categories/${cat.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          name: cat.name,
          prompt: cat.prompt || '',
          selection_mode: cat.selection_mode,
          max_selections: cat.max_selections,
          sort_order: cat.sort_order,
          is_enabled: !cat.is_enabled,
        }),
      });
      toast.success(`${cat.is_enabled ? 'Disabled' : 'Enabled'} "${cat.name}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSaveCategoryEdit = async (e) => {
    e.preventDefault();
    if (!editingCategory || !editingCategory.name.trim()) return;
    try {
      setBusyKey(`edit-cat-${editingCategory.id}`);
      await apiFetch(`/api/onboarding/census/categories/${editingCategory.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          name: editingCategory.name.trim(),
          prompt: (editingCategory.prompt || '').trim(),
          selection_mode: editingCategory.selection_mode,
          max_selections:
            editingCategory.selection_mode === 'single'
              ? 1
              : Math.max(1, Math.min(25, Number(editingCategory.max_selections) || 5)),
          sort_order: Number(editingCategory.sort_order) || 0,
          is_enabled: Boolean(editingCategory.is_enabled),
        }),
      });
      setEditingCategory(null);
      toast.success('Updated Census category.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSaveCensusOptEdit = async (e) => {
    e.preventDefault();
    if (!editingCensusOpt || !editingCensusOpt.label.trim()) {
      toast.error('Enter an option label.');
      return;
    }
    try {
      setBusyKey(`edit-copt-${editingCensusOpt.id}`);
      await apiFetch(`/api/onboarding/census/options/${editingCensusOpt.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          label: editingCensusOpt.label.trim(),
          description: (editingCensusOpt.description || '').trim(),
          emoji: (editingCensusOpt.emoji || '').trim() || null,
          role_id: editingCensusOpt.role_id || null,
          sort_order: Number(editingCensusOpt.sort_order) || 0,
        }),
      });
      setEditingCensusOpt(null);
      toast.success('Updated Census option (existing responses preserved).');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleDeleteCategory = async (cat) => {
    try {
      setBusyKey(`del-cat-${cat.id}`);
      await apiFetch(`/api/onboarding/census/categories/${cat.id}`, { method: 'DELETE' });
      toast.info(`Deleted Census category "${cat.name}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleAddCensusOption = async (e, catId) => {
    e.preventDefault();
    const draft = censusOptionDrafts[catId] || {};
    if (!draft.label?.trim()) {
      toast.error('Enter an option label.');
      return;
    }
    try {
      setBusyKey(`add-copt-${catId}`);
      await apiFetch(`/api/onboarding/census/categories/${catId}/options`, {
        method: 'POST',
        body: JSON.stringify({
          label: draft.label.trim(),
          description: (draft.description || '').trim(),
          emoji: (draft.emoji || '').trim() || null,
          role_id: draft.role_id || null,
        }),
      });
      setCensusOptionDrafts((prev) => ({
        ...prev,
        [catId]: { label: '', description: '', emoji: '', role_id: '' },
      }));
      toast.success(`Added option "${draft.label.trim()}".`);
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleDeleteCensusOption = async (optionId) => {
    try {
      setBusyKey(`del-copt-${optionId}`);
      await apiFetch(`/api/onboarding/census/options/${optionId}`, { method: 'DELETE' });
      toast.info('Removed Census option.');
      await loadAll();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handlePostCensusPanel = async () => {
    if (!censusPanelChannel) {
      toast.error('Pick a channel first.');
      return;
    }
    try {
      setBusyKey('post-census-panel');
      const res = await apiFetch('/api/actions/setup-census-panel', {
        method: 'POST',
        body: JSON.stringify({ channel_id: censusPanelChannel }),
      });
      toast.success(res.message || 'Posted Onboarding Census panel!');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyKey(null);
    }
  };

  const handleConfirmedDelete = async () => {
    if (!confirmDelete) return;
    const { kind, target } = confirmDelete;
    if (kind === 'group') {
      await handleDeleteGroup(target);
    } else if (kind === 'roleOption') {
      await handleDeleteRoleOption(target.id);
    } else if (kind === 'category') {
      await handleDeleteCategory(target);
    } else if (kind === 'censusOption') {
      await handleDeleteCensusOption(target.id);
    }
    setConfirmDelete(null);
  };

  if (loading && !censusData) {
    return <div className="text-sm text-ink-muted py-6">Loading self-roles &amp; census configuration...</div>;
  }

  return (
    <div className="space-y-5">
      {/* Sub-navigation */}
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          onClick={() => setSection('roles')}
          className={`inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold border transition-colors ${
            section === 'roles'
              ? 'bg-accent text-on-accent border-accent'
              : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
          }`}
        >
          <TagIcon className="h-4 w-4" aria-hidden="true" />
          Self-Assignable Roles ({roleGroups.length})
        </button>
        <button
          type="button"
          onClick={() => setSection('census')}
          className={`inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold border transition-colors ${
            section === 'census'
              ? 'bg-accent text-on-accent border-accent'
              : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
          }`}
        >
          <ClipboardDocumentCheckIcon className="h-4 w-4" aria-hidden="true" />
          Onboarding Census ({censusData?.categories?.length || 0})
        </button>
      </div>

      {/* SECTION A: SELF-ASSIGNABLE ROLES */}
      {section === 'roles' && (
        <div className="space-y-5">
          {isAdmin && (
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
              {/* Create Group */}
              <form onSubmit={handleCreateGroup} className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
                <h3 className="font-display text-sm font-bold text-ink">
                  New Self-Role Group (<code className="font-mono text-xs">/roles</code>)
                </h3>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <input
                    type="text"
                    aria-label="Self-role group name"
                    required
                    maxLength={80}
                    value={newGroupName}
                    onChange={(e) => setNewGroupName(e.target.value)}
                    placeholder="Group name (e.g. Ping Roles)"
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                  <select
                    aria-label="Self-role group selection mode"
                    value={newGroupMode}
                    onChange={(e) => setNewGroupMode(e.target.value)}
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  >
                    <option value="multi">Multi-select (pick any)</option>
                    <option value="single">Single-select (pick 1)</option>
                  </select>
                </div>
                <input
                  type="text"
                  aria-label="Self-role group description"
                  maxLength={300}
                  value={newGroupDesc}
                  onChange={(e) => setNewGroupDesc(e.target.value)}
                  placeholder="Optional short description shown in Discord..."
                  className="w-full rounded-xl bg-inset border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                />
                <div className="flex items-center justify-between gap-2">
                  {newGroupMode === 'multi' ? (
                    <label className="inline-flex items-center gap-2 text-xs text-ink-secondary">
                      Max picks:
                      <input
                        type="number"
                        min={1}
                        max={25}
                        value={newGroupMax}
                        onChange={(e) => setNewGroupMax(e.target.value)}
                        className="w-16 rounded-lg bg-inset border border-line px-2 py-1 text-xs text-ink"
                      />
                    </label>
                  ) : (
                    <span className="text-xs text-ink-muted">Members can hold 1 role in this group.</span>
                  )}
                  <button
                    type="submit"
                    disabled={busyKey === 'create-group'}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    <PlusIcon className="h-4 w-4" aria-hidden="true" />
                    Add Group
                  </button>
                </div>
              </form>

              {/* Post Roles Panel */}
              <div className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
                <h3 className="font-display text-sm font-bold text-ink">
                  Post Persistent Role Picker Panel
                </h3>
                <p className="text-xs text-ink-muted leading-relaxed">
                  Posts a permanent Discord card with a &ldquo;Pick Your Roles&rdquo; button. Each
                  member gets a private menu with their current roles pre-selected.
                </p>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <select
                    aria-label="Channel for persistent role picker panel"
                    value={rolesPanelChannel}
                    onChange={(e) => setRolesPanelChannel(e.target.value)}
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  >
                    <option value="">Choose channel...</option>
                    {textChannels.map((ch) => (
                      <option key={ch.id} value={ch.id}>
                        #{ch.name}
                      </option>
                    ))}
                  </select>
                  <input
                    type="text"
                    aria-label="Role picker panel heading"
                    maxLength={120}
                    value={rolesPanelTitle}
                    onChange={(e) => setRolesPanelTitle(e.target.value)}
                    placeholder="Optional panel heading..."
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>
                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={busyKey === 'post-roles-panel' || !rolesPanelChannel}
                    onClick={handlePostRolesPanel}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink hover:opacity-90 disabled:opacity-50"
                  >
                    <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" />
                    Post Role Picker Panel
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Existing Groups */}
          {roleGroups.length === 0 ? (
            <div className="wlm-ledger rounded-xl bg-card p-8 text-center text-sm text-ink-muted">
              No self-assignable role groups configured yet.
            </div>
          ) : (
            <div className="space-y-4">
              {roleGroups.map(({ group, options }) => {
                const draft = optionDrafts[group.id] || {
                  role_id: '',
                  label: '',
                  description: '',
                  emoji: '',
                };
                return (
                  <div key={group.id} className="wlm-ledger rounded-xl bg-card p-5 space-y-4">
                    {editingGroup?.id === group.id ? (
                      <form onSubmit={handleSaveGroupEdit} className="space-y-2.5 rounded-xl bg-inset border border-line p-3.5">
                        <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                          <input
                            type="text"
                            aria-label="Edit self-role group name"
                            required
                            maxLength={80}
                            value={editingGroup.name}
                            onChange={(e) =>
                              setEditingGroup((prev) => ({ ...prev, name: e.target.value }))
                            }
                            placeholder="Group name"
                            className="rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                          />
                          <select
                            aria-label="Edit self-role group selection mode"
                            value={editingGroup.selection_mode}
                            onChange={(e) =>
                              setEditingGroup((prev) => ({
                                ...prev,
                                selection_mode: e.target.value,
                                max_selections:
                                  e.target.value === 'single' ? 1 : prev.max_selections || 10,
                              }))
                            }
                            className="rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                          >
                            <option value="multi">Multi-select (pick any)</option>
                            <option value="single">Single-select (pick 1)</option>
                          </select>
                          <div className="flex items-center gap-2">
                            {editingGroup.selection_mode === 'multi' && (
                              <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary">
                                Max:
                                <input
                                  type="number"
                                  aria-label="Edit self-role group max selections"
                                  min={1}
                                  max={25}
                                  value={editingGroup.max_selections}
                                  onChange={(e) =>
                                    setEditingGroup((prev) => ({
                                      ...prev,
                                      max_selections: e.target.value,
                                    }))
                                  }
                                  className="w-16 rounded-lg bg-card border border-line px-2 py-1 text-xs text-ink"
                                />
                              </label>
                            )}
                            <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary">
                              Order:
                              <input
                                type="number"
                                aria-label="Edit self-role group sort order"
                                value={editingGroup.sort_order}
                                onChange={(e) =>
                                  setEditingGroup((prev) => ({
                                    ...prev,
                                    sort_order: e.target.value,
                                  }))
                                }
                                className="w-16 rounded-lg bg-card border border-line px-2 py-1 text-xs text-ink"
                              />
                            </label>
                          </div>
                        </div>
                        <input
                          type="text"
                          aria-label="Edit self-role group description"
                          maxLength={300}
                          value={editingGroup.description}
                          onChange={(e) =>
                            setEditingGroup((prev) => ({ ...prev, description: e.target.value }))
                          }
                          placeholder="Optional short description..."
                          className="w-full rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                        />
                        <div className="flex items-center justify-end gap-2">
                          <button
                            type="button"
                            onClick={() => setEditingGroup(null)}
                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-card border border-line text-ink-secondary hover:bg-hover"
                          >
                            <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Cancel
                          </button>
                          <button
                            type="submit"
                            disabled={busyKey === `edit-group-${group.id}`}
                            className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                          >
                            <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Save Group
                          </button>
                        </div>
                      </form>
                    ) : (
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div>
                          <div className="flex items-center gap-2">
                            <h4 className="font-display text-sm font-bold text-ink">{group.name}</h4>
                            <span className="px-2 py-0.5 rounded-full text-[11px] font-semibold bg-inset border border-line text-ink-secondary">
                              {group.selection_mode === 'single'
                                ? 'Single-select'
                                : `Multi (max ${group.max_selections})`}
                            </span>
                            <span
                              className={`px-2 py-0.5 rounded-full text-[11px] font-semibold border ${
                                group.is_enabled
                                  ? 'bg-sage-bg border-sage-border text-sage-ink'
                                  : 'bg-inset border-line text-ink-muted'
                              }`}
                            >
                              {group.is_enabled ? 'Enabled' : 'Disabled'}
                            </span>
                          </div>
                          {group.description && (
                            <p className="text-xs text-ink-muted mt-1">{group.description}</p>
                          )}
                        </div>
                        {isAdmin && (
                          <div className="flex items-center gap-2">
                            <button
                              type="button"
                              disabled={busyKey === `toggle-group-${group.id}`}
                              onClick={() => handleToggleGroup(group)}
                              className="px-2.5 py-1 rounded-lg text-xs font-medium bg-card border border-line hover:bg-hover text-ink-secondary"
                            >
                              {group.is_enabled ? 'Disable' : 'Enable'}
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                setEditingGroup({
                                  id: group.id,
                                  name: group.name || '',
                                  description: group.description || '',
                                  selection_mode: group.selection_mode || 'multi',
                                  max_selections: group.max_selections || 10,
                                  sort_order: group.sort_order ?? 0,
                                  is_enabled: Boolean(group.is_enabled),
                                })
                              }
                              className="p-1.5 rounded-lg text-ink-secondary hover:bg-hover hover:text-ink transition-colors"
                              aria-label={`Edit group ${group.name}`}
                            >
                              <PencilSquareIcon className="h-4 w-4" />
                            </button>
                            <button
                              type="button"
                              disabled={busyKey === `del-group-${group.id}`}
                              onClick={() =>
                                setConfirmDelete({
                                  kind: 'group',
                                  target: group,
                                  title: `Delete self-role group "${group.name}"?`,
                                  description:
                                    'This removes the group and all of its role options from /roles and persistent panels. Existing Discord roles on members are not removed.',
                                  confirmLabel: 'Delete Group',
                                })
                              }
                              className="p-1.5 rounded-lg text-clay-ink hover:bg-clay-bg transition-colors"
                              aria-label={`Delete group ${group.name}`}
                            >
                              <TrashIcon className="h-4 w-4" />
                            </button>
                          </div>
                        )}
                      </div>
                    )}

                    {/* Options list */}
                    {options.length > 0 ? (
                      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2">
                        {options.map((opt) =>
                          editingRoleOpt?.id === opt.id ? (
                            <form
                              key={opt.id}
                              onSubmit={handleSaveRoleOptEdit}
                              className="sm:col-span-2 lg:col-span-3 rounded-xl bg-inset border border-accent-border p-3 space-y-2 text-xs"
                            >
                              <div className="grid grid-cols-1 sm:grid-cols-12 gap-2">
                                <select
                                  aria-label={`Edit role for ${opt.label}`}
                                  value={editingRoleOpt.role_id}
                                  onChange={(e) =>
                                    setEditingRoleOpt((prev) => ({
                                      ...prev,
                                      role_id: e.target.value,
                                    }))
                                  }
                                  className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                                >
                                  <option value="">Safe role...</option>
                                  {safeRoles.map((r) => (
                                    <option key={r.id} value={r.id}>
                                      @{r.name}
                                    </option>
                                  ))}
                                </select>
                                <input
                                  type="text"
                                  aria-label={`Edit label for ${opt.label}`}
                                  required
                                  maxLength={80}
                                  value={editingRoleOpt.label}
                                  onChange={(e) =>
                                    setEditingRoleOpt((prev) => ({
                                      ...prev,
                                      label: e.target.value,
                                    }))
                                  }
                                  placeholder="Label"
                                  className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                                />
                                <input
                                  type="text"
                                  aria-label={`Edit description for ${opt.label}`}
                                  maxLength={100}
                                  value={editingRoleOpt.description}
                                  onChange={(e) =>
                                    setEditingRoleOpt((prev) => ({
                                      ...prev,
                                      description: e.target.value,
                                    }))
                                  }
                                  placeholder="Short description (optional)"
                                  className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                                />
                                <input
                                  type="text"
                                  aria-label={`Edit emoji for ${opt.label}`}
                                  maxLength={64}
                                  value={editingRoleOpt.emoji}
                                  onChange={(e) =>
                                    setEditingRoleOpt((prev) => ({
                                      ...prev,
                                      emoji: e.target.value,
                                    }))
                                  }
                                  placeholder="Emoji or <:name:id>"
                                  className="sm:col-span-2 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                                />
                                <input
                                  type="number"
                                  aria-label={`Edit sort order for ${opt.label}`}
                                  value={editingRoleOpt.sort_order}
                                  onChange={(e) =>
                                    setEditingRoleOpt((prev) => ({
                                      ...prev,
                                      sort_order: e.target.value,
                                    }))
                                  }
                                  placeholder="Order"
                                  className="sm:col-span-1 rounded-xl bg-card border border-line px-2 py-1.5 text-xs text-ink"
                                />
                              </div>
                              <div className="flex items-center justify-end gap-2">
                                <button
                                  type="button"
                                  onClick={() => setEditingRoleOpt(null)}
                                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-card border border-line text-ink-secondary hover:bg-hover"
                                >
                                  <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                  Cancel
                                </button>
                                <button
                                  type="submit"
                                  disabled={busyKey === `edit-opt-${opt.id}`}
                                  className="wlm-pressable inline-flex items-center gap-1 px-3 py-1 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                                >
                                  <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                  Save
                                </button>
                              </div>
                            </form>
                          ) : (
                            <div
                              key={opt.id}
                              className="flex items-center justify-between gap-2 rounded-xl bg-inset border border-line px-3 py-2 text-xs"
                            >
                              <div className="min-w-0">
                                <p className="font-semibold text-ink truncate">
                                  {opt.emoji ? `${opt.emoji} ` : ''}
                                  {opt.label}
                                </p>
                                <p className="text-[11px] text-ink-muted truncate">
                                  @{roleNameMap.get(opt.role_id) || opt.role_id}
                                  {opt.description ? ` · ${opt.description}` : ''}
                                </p>
                              </div>
                              {isAdmin && (
                                <div className="flex items-center gap-0.5 shrink-0">
                                  <button
                                    type="button"
                                    onClick={() =>
                                      setEditingRoleOpt({
                                        id: opt.id,
                                        role_id: opt.role_id || '',
                                        label: opt.label || '',
                                        description: opt.description || '',
                                        emoji: opt.emoji || '',
                                        sort_order: opt.sort_order ?? 0,
                                      })
                                    }
                                    className="text-ink-muted hover:text-ink p-1"
                                    aria-label={`Edit ${opt.label}`}
                                  >
                                    <PencilSquareIcon className="h-3.5 w-3.5" />
                                  </button>
                                  <button
                                    type="button"
                                    disabled={busyKey === `del-opt-${opt.id}`}
                                    onClick={() =>
                                      setConfirmDelete({
                                        kind: 'roleOption',
                                        target: opt,
                                        title: `Remove role option "${opt.label}"?`,
                                        description:
                                          'Members will no longer see this role in the /roles picker. Existing Discord roles on members are not removed.',
                                        confirmLabel: 'Remove Option',
                                      })
                                    }
                                    className="text-ink-muted hover:text-clay-ink p-1"
                                    aria-label={`Remove ${opt.label}`}
                                  >
                                    <TrashIcon className="h-3.5 w-3.5" />
                                  </button>
                                </div>
                              )}
                            </div>
                          )
                        )}
                      </div>
                    ) : (
                      <p className="text-xs text-ink-muted">No role options in this group yet.</p>
                    )}

                    {/* Add Option form */}
                    {isAdmin && options.length < 25 && (
                      <form
                        onSubmit={(e) => handleAddRoleOption(e, group.id)}
                        className="grid grid-cols-1 sm:grid-cols-12 gap-2 pt-3 border-t border-line"
                      >
                        <select
                          aria-label={`Safe role for ${group.name}`}
                          value={draft.role_id}
                          onChange={(e) => {
                            const rid = e.target.value;
                            setOptionDrafts((prev) => ({
                              ...prev,
                              [group.id]: {
                                ...draft,
                                role_id: rid,
                                label: draft.label || roleNameMap.get(rid) || '',
                              },
                            }));
                          }}
                          className="sm:col-span-3 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                        >
                          <option value="">Safe role...</option>
                          {safeRoles.map((r) => (
                            <option key={r.id} value={r.id}>
                              @{r.name}
                            </option>
                          ))}
                        </select>
                        <input
                          type="text"
                          aria-label={`Role option label for ${group.name}`}
                          maxLength={80}
                          value={draft.label}
                          onChange={(e) =>
                            setOptionDrafts((prev) => ({
                              ...prev,
                              [group.id]: { ...draft, label: e.target.value },
                            }))
                          }
                          placeholder="Label"
                          className="sm:col-span-3 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                        />
                        <input
                          type="text"
                          aria-label={`Role option description for ${group.name}`}
                          maxLength={100}
                          value={draft.description}
                          onChange={(e) =>
                            setOptionDrafts((prev) => ({
                              ...prev,
                              [group.id]: { ...draft, description: e.target.value },
                            }))
                          }
                          placeholder="Short description (optional)"
                          className="sm:col-span-2 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                        />
                        <input
                          type="text"
                          aria-label={`Role option emoji for ${group.name}`}
                          maxLength={64}
                          value={draft.emoji}
                          onChange={(e) =>
                            setOptionDrafts((prev) => ({
                              ...prev,
                              [group.id]: { ...draft, emoji: e.target.value },
                            }))
                          }
                          placeholder="Emoji or <:name:id>"
                          className="sm:col-span-2 rounded-xl bg-inset border border-line px-2 py-1.5 text-xs text-ink"
                        />
                        <button
                          type="submit"
                          disabled={busyKey === `add-opt-${group.id}`}
                          className="sm:col-span-2 wlm-pressable rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-3 py-1.5 disabled:opacity-50"
                        >
                          Add Role
                        </button>
                      </form>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {/* SECTION B: ONBOARDING CENSUS */}
      {section === 'census' && (
        <div className="space-y-5">
          {/* Anonymized Aggregate Summary */}
          <div className="wlm-ledger rounded-xl bg-card p-5 space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 className="font-display text-sm font-bold text-ink flex items-center gap-2">
                  <ChartBarIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                  Anonymized Census Breakdown
                </h3>
                <p className="text-xs text-ink-muted mt-0.5">
                  Aggregate counts only. Individual responses stay private to each member&apos;s
                  GDPR export.
                </p>
              </div>
              <span className="px-3 py-1 rounded-full text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink tabular-nums">
                {formatNumber(censusData?.summary?.total_unique_respondents || 0)} respondents
              </span>
            </div>

            {(censusData?.summary?.categories || []).length > 0 ? (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                {censusData.summary.categories.map((cat) => (
                  <div key={cat.category_id} className="rounded-xl bg-inset border border-line p-3.5 space-y-2">
                    <div className="flex items-center justify-between text-xs">
                      <strong className="text-ink">{cat.name}</strong>
                      <span className="text-ink-muted tabular-nums">
                        {formatNumber(cat.unique_respondents)} answered
                      </span>
                    </div>
                    <div className="space-y-1.5">
                      {cat.options.map((opt) => {
                        const pct =
                          cat.unique_respondents > 0
                            ? Math.round((opt.response_count / cat.unique_respondents) * 100)
                            : 0;
                        return (
                          <div key={opt.option_id} className="space-y-0.5">
                            <div className="flex items-center justify-between text-[11px] text-ink-secondary">
                              <span className="truncate">{opt.label}</span>
                              <span className="tabular-nums font-medium">
                                {formatNumber(opt.response_count)} ({pct}%)
                              </span>
                            </div>
                            <div className="h-1.5 rounded-full bg-card overflow-hidden">
                              <div
                                className="h-full rounded-full bg-accent transition-all"
                                style={{ width: `${Math.min(100, pct)}%` }}
                              />
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <p className="text-xs text-ink-muted">No Census categories configured yet.</p>
            )}
          </div>

          {isAdmin && (
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
              {/* Census Settings */}
              <form onSubmit={handleSaveCensusSettings} className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
                <h3 className="font-display text-sm font-bold text-ink">Census Settings</h3>
                <label className="flex items-center gap-2 text-sm text-ink cursor-pointer">
                  <input
                    type="checkbox"
                    checked={censusEnabled}
                    onChange={(e) => setCensusEnabled(e.target.checked)}
                    className="rounded border-line text-accent focus:ring-accent"
                  />
                  Enable Onboarding Census (<code className="font-mono text-xs">/census</code>)
                </label>
                <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                  <input
                    type="checkbox"
                    checked={censusInDm}
                    onChange={(e) => setCensusInDm(e.target.checked)}
                    className="rounded border-line text-accent focus:ring-accent"
                  />
                  Embed &ldquo;Complete Onboarding Census&rdquo; button inside the Welcome DM
                </label>
                <textarea
                  aria-label="Onboarding census intro copy"
                  rows={2}
                  maxLength={500}
                  value={censusIntro}
                  onChange={(e) => setCensusIntro(e.target.value)}
                  placeholder="Optional friendly intro copy shown above the census dropdowns..."
                  className="w-full rounded-xl bg-inset border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                />
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <select
                      aria-label="Channel for census panel"
                      value={censusPanelChannel}
                      onChange={(e) => setCensusPanelChannel(e.target.value)}
                      className="rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                    >
                      <option value="">Post panel in...</option>
                      {textChannels.map((ch) => (
                        <option key={ch.id} value={ch.id}>
                          #{ch.name}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      disabled={!censusPanelChannel || busyKey === 'post-census-panel'}
                      onClick={handlePostCensusPanel}
                      className="wlm-pressable px-3 py-1.5 rounded-xl text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink disabled:opacity-50"
                    >
                      Post Panel
                    </button>
                  </div>
                  <button
                    type="submit"
                    disabled={busyKey === 'save-census-settings'}
                    className="wlm-pressable px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    Save Settings
                  </button>
                </div>
              </form>

              {/* Create Category */}
              <form onSubmit={handleCreateCategory} className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
                <h3 className="font-display text-sm font-bold text-ink">New Census Category</h3>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <input
                    type="text"
                    aria-label="New census category name"
                    required
                    maxLength={80}
                    value={newCatName}
                    onChange={(e) => setNewCatName(e.target.value)}
                    placeholder="Category (e.g. Learning Goals)"
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink"
                  />
                  <select
                    aria-label="New census category selection mode"
                    value={newCatMode}
                    onChange={(e) => setNewCatMode(e.target.value)}
                    className="rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink"
                  >
                    <option value="single">Single choice (pick 1)</option>
                    <option value="multi">Multiple choice</option>
                  </select>
                </div>
                <input
                  type="text"
                  aria-label="New census category question prompt"
                  maxLength={200}
                  value={newCatPrompt}
                  onChange={(e) => setNewCatPrompt(e.target.value)}
                  placeholder="Optional question prompt..."
                  className="w-full rounded-xl bg-inset border border-line px-3 py-2 text-xs text-ink"
                />
                <div className="flex items-center justify-between gap-2">
                  {newCatMode === 'multi' ? (
                    <label className="inline-flex items-center gap-2 text-xs text-ink-secondary">
                      Max picks:
                      <input
                        type="number"
                        min={1}
                        max={25}
                        value={newCatMax}
                        onChange={(e) => setNewCatMax(e.target.value)}
                        className="w-16 rounded-lg bg-inset border border-line px-2 py-1 text-xs text-ink"
                      />
                    </label>
                  ) : (
                    <span className="text-xs text-ink-muted">Single dropdown pick per member.</span>
                  )}
                  <button
                    type="submit"
                    disabled={busyKey === 'create-cat'}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    <PlusIcon className="h-4 w-4" aria-hidden="true" />
                    Add Category
                  </button>
                </div>
              </form>
            </div>
          )}

          {/* Category Cards */}
          {(censusData?.categories || []).map(({ category, options }) => {
            const draft = censusOptionDrafts[category.id] || {
              label: '',
              description: '',
              emoji: '',
              role_id: '',
            };
            return (
              <div key={category.id} className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
                {editingCategory?.id === category.id ? (
                  <form
                    onSubmit={handleSaveCategoryEdit}
                    className="space-y-2.5 rounded-xl bg-inset border border-line p-3.5"
                  >
                    <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                      <input
                        type="text"
                        aria-label="Edit census category name"
                        required
                        maxLength={80}
                        value={editingCategory.name}
                        onChange={(e) =>
                          setEditingCategory((prev) => ({ ...prev, name: e.target.value }))
                        }
                        placeholder="Category name"
                        className="rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                      />
                      <select
                        aria-label="Edit census category selection mode"
                        value={editingCategory.selection_mode}
                        onChange={(e) =>
                          setEditingCategory((prev) => ({
                            ...prev,
                            selection_mode: e.target.value,
                            max_selections:
                              e.target.value === 'single' ? 1 : prev.max_selections || 5,
                          }))
                        }
                        className="rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                      >
                        <option value="single">Single choice (pick 1)</option>
                        <option value="multi">Multiple choice</option>
                      </select>
                      <div className="flex items-center gap-2">
                        {editingCategory.selection_mode === 'multi' && (
                          <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary">
                            Max:
                            <input
                              type="number"
                              aria-label="Edit census category max selections"
                              min={1}
                              max={25}
                              value={editingCategory.max_selections}
                              onChange={(e) =>
                                setEditingCategory((prev) => ({
                                  ...prev,
                                  max_selections: e.target.value,
                                }))
                              }
                              className="w-16 rounded-lg bg-card border border-line px-2 py-1 text-xs text-ink"
                            />
                          </label>
                        )}
                        <label className="inline-flex items-center gap-1.5 text-xs text-ink-secondary">
                          Order:
                          <input
                            type="number"
                            aria-label="Edit census category sort order"
                            value={editingCategory.sort_order}
                            onChange={(e) =>
                              setEditingCategory((prev) => ({
                                ...prev,
                                sort_order: e.target.value,
                              }))
                            }
                            className="w-16 rounded-lg bg-card border border-line px-2 py-1 text-xs text-ink"
                          />
                        </label>
                      </div>
                    </div>
                    <input
                      type="text"
                      aria-label="Edit census category question prompt"
                      maxLength={200}
                      value={editingCategory.prompt}
                      onChange={(e) =>
                        setEditingCategory((prev) => ({ ...prev, prompt: e.target.value }))
                      }
                      placeholder="Optional question prompt..."
                      className="w-full rounded-xl bg-card border border-line px-3 py-1.5 text-xs text-ink"
                    />
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[11px] text-ink-muted">
                        Editing preserves existing member census responses.
                      </span>
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          onClick={() => setEditingCategory(null)}
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-card border border-line text-ink-secondary hover:bg-hover"
                        >
                          <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Cancel
                        </button>
                        <button
                          type="submit"
                          disabled={busyKey === `edit-cat-${category.id}`}
                          className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                        >
                          <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Save Category
                        </button>
                      </div>
                    </div>
                  </form>
                ) : (
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div>
                      <div className="flex items-center gap-2">
                        <h4 className="font-display text-sm font-bold text-ink">{category.name}</h4>
                        <span className="px-2 py-0.5 rounded-full text-[11px] font-semibold bg-inset border border-line text-ink-secondary">
                          {category.selection_mode === 'single'
                            ? 'Single choice'
                            : `Multi (max ${category.max_selections})`}
                        </span>
                        <span
                          className={`px-2 py-0.5 rounded-full text-[11px] font-semibold border ${
                            category.is_enabled
                              ? 'bg-sage-bg border-sage-border text-sage-ink'
                              : 'bg-inset border-line text-ink-muted'
                          }`}
                        >
                          {category.is_enabled ? 'Enabled' : 'Disabled'}
                        </span>
                      </div>
                      {category.prompt && (
                        <p className="text-xs text-ink-muted mt-0.5">{category.prompt}</p>
                      )}
                    </div>
                    {isAdmin && (
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          disabled={busyKey === `toggle-cat-${category.id}`}
                          onClick={() => handleToggleCategory(category)}
                          className="px-2.5 py-1 rounded-lg text-xs font-medium bg-card border border-line hover:bg-hover text-ink-secondary"
                        >
                          {category.is_enabled ? 'Disable' : 'Enable'}
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            setEditingCategory({
                              id: category.id,
                              name: category.name || '',
                              prompt: category.prompt || '',
                              selection_mode: category.selection_mode || 'single',
                              max_selections: category.max_selections || 1,
                              sort_order: category.sort_order ?? 0,
                              is_enabled: Boolean(category.is_enabled),
                            })
                          }
                          className="p-1.5 rounded-lg text-ink-secondary hover:bg-hover hover:text-ink transition-colors"
                          aria-label={`Edit category ${category.name}`}
                        >
                          <PencilSquareIcon className="h-4 w-4" />
                        </button>
                        <button
                          type="button"
                          disabled={busyKey === `del-cat-${category.id}`}
                          onClick={() =>
                            setConfirmDelete({
                              kind: 'category',
                              target: category,
                              title: `Delete Census category "${category.name}"?`,
                              description:
                                'This permanently deletes the category, its choices, and its saved responses from the Onboarding Census.',
                              confirmLabel: 'Delete Category',
                            })
                          }
                          className="p-1.5 rounded-lg text-clay-ink hover:bg-clay-bg"
                          aria-label={`Delete category ${category.name}`}
                        >
                          <TrashIcon className="h-4 w-4" />
                        </button>
                      </div>
                    )}
                  </div>
                )}

                {options.length > 0 ? (
                  <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2">
                    {options.map((opt) =>
                      editingCensusOpt?.id === opt.id ? (
                        <form
                          key={opt.id}
                          onSubmit={handleSaveCensusOptEdit}
                          className="sm:col-span-2 lg:col-span-3 rounded-xl bg-inset border border-accent-border p-3 space-y-2 text-xs"
                        >
                          <div className="grid grid-cols-1 sm:grid-cols-12 gap-2">
                            <input
                              type="text"
                              aria-label={`Edit label for ${opt.label}`}
                              required
                              maxLength={80}
                              value={editingCensusOpt.label}
                              onChange={(e) =>
                                setEditingCensusOpt((prev) => ({ ...prev, label: e.target.value }))
                              }
                              placeholder="Choice label"
                              className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                            />
                            <input
                              type="text"
                              aria-label={`Edit description for ${opt.label}`}
                              maxLength={100}
                              value={editingCensusOpt.description}
                              onChange={(e) =>
                                setEditingCensusOpt((prev) => ({
                                  ...prev,
                                  description: e.target.value,
                                }))
                              }
                              placeholder="Description (optional)"
                              className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                            />
                            <select
                              aria-label={`Edit mapped role for ${opt.label}`}
                              value={editingCensusOpt.role_id}
                              onChange={(e) =>
                                setEditingCensusOpt((prev) => ({
                                  ...prev,
                                  role_id: e.target.value,
                                }))
                              }
                              className="sm:col-span-3 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                            >
                              <option value="">Optional mapped role (none)</option>
                              {safeRoles.map((r) => (
                                <option key={r.id} value={r.id}>
                                  @{r.name}
                                </option>
                              ))}
                            </select>
                            <input
                              type="text"
                              aria-label={`Edit emoji for ${opt.label}`}
                              maxLength={64}
                              value={editingCensusOpt.emoji}
                              onChange={(e) =>
                                setEditingCensusOpt((prev) => ({ ...prev, emoji: e.target.value }))
                              }
                              placeholder="Emoji or <:name:id>"
                              className="sm:col-span-2 rounded-xl bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                            />
                            <input
                              type="number"
                              aria-label={`Edit sort order for ${opt.label}`}
                              value={editingCensusOpt.sort_order}
                              onChange={(e) =>
                                setEditingCensusOpt((prev) => ({
                                  ...prev,
                                  sort_order: e.target.value,
                                }))
                              }
                              placeholder="Order"
                              className="sm:col-span-1 rounded-xl bg-card border border-line px-2 py-1.5 text-xs text-ink"
                            />
                          </div>
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11px] text-ink-muted">
                              Editing preserves existing member responses.
                            </span>
                            <div className="flex items-center gap-2">
                              <button
                                type="button"
                                onClick={() => setEditingCensusOpt(null)}
                                className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-card border border-line text-ink-secondary hover:bg-hover"
                              >
                                <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Cancel
                              </button>
                              <button
                                type="submit"
                                disabled={busyKey === `edit-copt-${opt.id}`}
                                className="wlm-pressable inline-flex items-center gap-1 px-3 py-1 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                              >
                                <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Save
                              </button>
                            </div>
                          </div>
                        </form>
                      ) : (
                        <div
                          key={opt.id}
                          className="flex items-center justify-between gap-2 rounded-xl bg-inset border border-line px-3 py-2 text-xs"
                        >
                          <div className="min-w-0">
                            <p className="font-semibold text-ink truncate">
                              {opt.emoji ? `${opt.emoji} ` : ''}
                              {opt.label}
                            </p>
                            <p className="text-[11px] text-ink-muted truncate">
                              {opt.role_id
                                ? `Grants @${roleNameMap.get(opt.role_id) || opt.role_id}`
                                : 'Answer only (no role)'}
                            </p>
                          </div>
                          {isAdmin && (
                            <div className="flex items-center gap-0.5 shrink-0">
                              <button
                                type="button"
                                onClick={() =>
                                  setEditingCensusOpt({
                                    id: opt.id,
                                    label: opt.label || '',
                                    description: opt.description || '',
                                    emoji: opt.emoji || '',
                                    role_id: opt.role_id || '',
                                    sort_order: opt.sort_order ?? 0,
                                  })
                                }
                                className="text-ink-muted hover:text-ink p-1"
                                aria-label={`Edit ${opt.label}`}
                              >
                                <PencilSquareIcon className="h-3.5 w-3.5" />
                              </button>
                              <button
                                type="button"
                                disabled={busyKey === `del-copt-${opt.id}`}
                                onClick={() =>
                                  setConfirmDelete({
                                    kind: 'censusOption',
                                    target: opt,
                                    title: `Remove Census choice "${opt.label}"?`,
                                    description:
                                      'This removes this choice and its response counts from the Onboarding Census.',
                                    confirmLabel: 'Remove Choice',
                                  })
                                }
                                className="text-ink-muted hover:text-clay-ink p-1"
                                aria-label={`Remove ${opt.label}`}
                              >
                                <TrashIcon className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          )}
                        </div>
                      )
                    )}
                  </div>
                ) : (
                  <p className="text-xs text-ink-muted">No options in this category yet.</p>
                )}

                {isAdmin && options.length < 25 && (
                  <form
                    onSubmit={(e) => handleAddCensusOption(e, category.id)}
                    className="grid grid-cols-1 sm:grid-cols-12 gap-2 pt-3 border-t border-line"
                  >
                    <input
                      type="text"
                      aria-label={`Choice label for ${category.name}`}
                      required
                      maxLength={80}
                      value={draft.label}
                      onChange={(e) =>
                        setCensusOptionDrafts((prev) => ({
                          ...prev,
                          [category.id]: { ...draft, label: e.target.value },
                        }))
                      }
                      placeholder="Choice label"
                      className="sm:col-span-3 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                    />
                    <input
                      type="text"
                      aria-label={`Choice description for ${category.name}`}
                      maxLength={100}
                      value={draft.description}
                      onChange={(e) =>
                        setCensusOptionDrafts((prev) => ({
                          ...prev,
                          [category.id]: { ...draft, description: e.target.value },
                        }))
                      }
                      placeholder="Description (optional)"
                      className="sm:col-span-2 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                    />
                    <select
                      aria-label={`Mapped role for choice in ${category.name}`}
                      value={draft.role_id}
                      onChange={(e) =>
                        setCensusOptionDrafts((prev) => ({
                          ...prev,
                          [category.id]: { ...draft, role_id: e.target.value },
                        }))
                      }
                      className="sm:col-span-3 rounded-xl bg-inset border border-line px-2.5 py-1.5 text-xs text-ink"
                    >
                      <option value="">Optional mapped role (none)</option>
                      {safeRoles.map((r) => (
                        <option key={r.id} value={r.id}>
                          @{r.name}
                        </option>
                      ))}
                    </select>
                    <input
                      type="text"
                      aria-label={`Choice emoji for ${category.name}`}
                      maxLength={64}
                      value={draft.emoji}
                      onChange={(e) =>
                        setCensusOptionDrafts((prev) => ({
                          ...prev,
                          [category.id]: { ...draft, emoji: e.target.value },
                        }))
                      }
                      placeholder="Emoji or <:name:id>"
                      className="sm:col-span-2 rounded-xl bg-inset border border-line px-2 py-1.5 text-xs text-ink"
                    />
                    <button
                      type="submit"
                      disabled={busyKey === `add-copt-${category.id}`}
                      className="sm:col-span-2 wlm-pressable rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-3 py-1.5 disabled:opacity-50"
                    >
                      Add Choice
                    </button>
                  </form>
                )}
              </div>
            );
          })}
        </div>
      )}

      <ConfirmDialog
        open={Boolean(confirmDelete)}
        variant="danger"
        title={confirmDelete?.title || 'Confirm deletion'}
        description={confirmDelete?.description || ''}
        confirmLabel={confirmDelete?.confirmLabel || 'Delete'}
        busy={Boolean(busyKey && busyKey.startsWith('del-'))}
        onConfirm={handleConfirmedDelete}
        onCancel={() => setConfirmDelete(null)}
      />
    </div>
  );
}
