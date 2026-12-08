import {
  ChatBubbleLeftRightIcon,
  FolderIcon,
  HashtagIcon,
  MegaphoneIcon,
  RadioIcon,
  SpeakerWaveIcon,
} from '@heroicons/react/24/outline';

export const CHANNEL_KINDS = {
  category: {
    id: 'category',
    label: 'Category',
    shortLabel: 'Category',
    icon: FolderIcon,
    description: 'Groups related channels and provides shared permission defaults.',
    sortGroup: -1,
    creatable: true,
    communityRequired: false,
    newsFeatureRequired: false,
    supportsTopic: false,
    maxTopicLength: 0,
    supportsSlowmode: false,
    supportsNsfw: false,
    supportsAutoArchive: false,
    supportsThreadSlowmode: false,
    supportsVoice: false,
    supportsForum: false,
  },
  text: {
    id: 'text',
    label: 'Text Channel',
    shortLabel: 'Text',
    icon: HashtagIcon,
    description: 'Standard chat channel for messages, images, and threads.',
    sortGroup: 0,
    creatable: true,
    communityRequired: false,
    newsFeatureRequired: false,
    supportsTopic: true,
    maxTopicLength: 1024,
    supportsSlowmode: true,
    supportsNsfw: true,
    supportsAutoArchive: true,
    supportsThreadSlowmode: true,
    supportsVoice: false,
    supportsForum: false,
  },
  news: {
    id: 'news',
    label: 'Announcement Channel',
    shortLabel: 'Announcement',
    icon: MegaphoneIcon,
    description: 'Publish server updates that other servers can follow.',
    sortGroup: 0,
    creatable: true,
    communityRequired: false,
    newsFeatureRequired: true,
    supportsTopic: true,
    maxTopicLength: 1024,
    supportsSlowmode: false,
    supportsNsfw: true,
    supportsAutoArchive: true,
    supportsThreadSlowmode: false,
    supportsVoice: false,
    supportsForum: false,
  },
  forum: {
    id: 'forum',
    label: 'Forum Channel',
    shortLabel: 'Forum',
    icon: ChatBubbleLeftRightIcon,
    description: 'Organized discussion board with posts, tags, and post guidelines.',
    sortGroup: 0,
    creatable: true,
    communityRequired: true,
    newsFeatureRequired: false,
    supportsTopic: true,
    maxTopicLength: 4096,
    supportsSlowmode: true,
    supportsNsfw: true,
    supportsAutoArchive: true,
    supportsThreadSlowmode: true,
    supportsVoice: false,
    supportsForum: true,
  },
  voice: {
    id: 'voice',
    label: 'Voice Channel',
    shortLabel: 'Voice',
    icon: SpeakerWaveIcon,
    description: 'Live audio, video, and screen sharing with bitrate and user limits.',
    sortGroup: 1,
    creatable: true,
    communityRequired: false,
    newsFeatureRequired: false,
    supportsTopic: false,
    maxTopicLength: 0,
    supportsSlowmode: true,
    supportsNsfw: true,
    supportsAutoArchive: false,
    supportsThreadSlowmode: false,
    supportsVoice: true,
    supportsForum: false,
  },
  stage: {
    id: 'stage',
    label: 'Stage Channel',
    shortLabel: 'Stage',
    icon: RadioIcon,
    description: 'Moderated audio events with speakers and an audience.',
    sortGroup: 1,
    creatable: true,
    communityRequired: true,
    newsFeatureRequired: false,
    supportsTopic: false,
    maxTopicLength: 0,
    supportsSlowmode: true,
    supportsNsfw: true,
    supportsAutoArchive: false,
    supportsThreadSlowmode: false,
    supportsVoice: true,
    supportsForum: false,
  },
  other: {
    id: 'other',
    label: 'Channel',
    shortLabel: 'Other',
    icon: HashtagIcon,
    description: 'Other Discord channel type.',
    sortGroup: 2,
    creatable: false,
    communityRequired: false,
    newsFeatureRequired: false,
    supportsTopic: false,
    maxTopicLength: 0,
    supportsSlowmode: false,
    supportsNsfw: false,
    supportsAutoArchive: false,
    supportsThreadSlowmode: false,
    supportsVoice: false,
    supportsForum: false,
  },
};

export function getChannelKindMeta(kind) {
  return CHANNEL_KINDS[kind] || CHANNEL_KINDS.other;
}

export function getChannelSortGroup(kind) {
  return getChannelKindMeta(kind).sortGroup;
}

export const SLOWMODE_PRESETS = [
  { value: 0, label: 'Off' },
  { value: 5, label: '5s' },
  { value: 10, label: '10s' },
  { value: 30, label: '30s' },
  { value: 60, label: '1m' },
  { value: 300, label: '5m' },
  { value: 900, label: '15m' },
  { value: 3600, label: '1h' },
  { value: 21600, label: '6h' },
];

export const AUTO_ARCHIVE_OPTIONS = [
  { value: 60, label: '1 Hour' },
  { value: 1440, label: '24 Hours' },
  { value: 4320, label: '3 Days' },
  { value: 10080, label: '1 Week' },
];

export const VIDEO_QUALITY_OPTIONS = [
  { value: 1, label: 'Auto (Recommended)' },
  { value: 2, label: '720p Full' },
];

export const RTC_REGION_OPTIONS = [
  { value: '', label: 'Automatic' },
  { value: 'us-east', label: 'US East' },
  { value: 'us-central', label: 'US Central' },
  { value: 'us-south', label: 'US South' },
  { value: 'us-west', label: 'US West' },
  { value: 'rotterdam', label: 'Rotterdam (Europe)' },
  { value: 'singapore', label: 'Singapore' },
  { value: 'sydney', label: 'Sydney' },
  { value: 'japan', label: 'Japan' },
  { value: 'brazil', label: 'Brazil' },
  { value: 'hongkong', label: 'Hong Kong' },
  { value: 'india', label: 'India' },
  { value: 'southafrica', label: 'South Africa' },
];

export const FORUM_SORT_ORDER_OPTIONS = [
  { value: '', label: 'Default (Latest Activity)' },
  { value: '0', label: 'Latest Activity' },
  { value: '1', label: 'Creation Date' },
];

export const FORUM_LAYOUT_OPTIONS = [
  { value: 0, label: 'Not Set' },
  { value: 1, label: 'List View' },
  { value: 2, label: 'Gallery View' },
];

export function formatSlowmode(seconds) {
  const s = Number(seconds) || 0;
  if (s <= 0) return 'Off';
  if (s < 60) return `${s}s`;
  if (s % 3600 === 0) return `${s / 3600}h`;
  if (s % 60 === 0) return `${s / 60}m`;
  return `${s}s`;
}

export function formatBitrateKbps(bps) {
  const value = Number(bps) || 64000;
  return `${Math.round(value / 1000)} kbps`;
}

export function formatAutoArchive(minutes) {
  const found = AUTO_ARCHIVE_OPTIONS.find((opt) => opt.value === Number(minutes));
  return found ? found.label : `${minutes}m`;
}

export function buildTreeStateFromSnapshot(snapshot) {
  if (!snapshot) {
    return { uncategorized: [], categories: [] };
  }
  return {
    uncategorized: (snapshot.uncategorized || []).map((ch) => ({ ...ch })),
    categories: (snapshot.categories || []).map((group) => ({
      category: { ...group.category },
      channels: (group.channels || []).map((ch) => ({ ...ch })),
    })),
  };
}

export function flattenChannelsFromTree(tree) {
  if (!tree) return [];
  const all = [];
  for (const ch of tree.uncategorized || []) {
    all.push(ch);
  }
  for (const group of tree.categories || []) {
    all.push(group.category);
    for (const ch of group.channels || []) {
      all.push(ch);
    }
  }
  return all;
}

export function findChannelInTree(tree, channelId) {
  if (!tree || !channelId) return null;
  for (const ch of tree.uncategorized || []) {
    if (ch.id === channelId) return ch;
  }
  for (const group of tree.categories || []) {
    if (group.category.id === channelId) return group.category;
    for (const ch of group.channels || []) {
      if (ch.id === channelId) return ch;
    }
  }
  return null;
}

/**
 * Returns `true` when both the acting admin and the bot can manage this channel/category.
 * Omitted capability flags default to manageable so pure helper tests without full DTOs stay ergonomic.
 */
export function isChannelManageable(ch) {
  return Boolean(ch) && ch.actor_can_manage !== false && ch.bot_can_manage !== false;
}

/**
 * Reorder a category up (`delta = -1`) or down (`delta = 1`), or to an exact index.
 */
export function reorderCategoryInTree(tree, categoryId, targetIndex) {
  const list = [...tree.categories];
  const fromIdx = list.findIndex((g) => g.category.id === categoryId);
  if (fromIdx === -1) return tree;
  if (!isChannelManageable(list[fromIdx].category)) return tree;
  const clamped = Math.max(0, Math.min(list.length - 1, targetIndex));
  if (clamped === fromIdx) return tree;
  const [moved] = list.splice(fromIdx, 1);
  list.splice(clamped, 0, moved);
  return { ...tree, categories: list };
}

function sortChannelsPreservingGroupOrder(channels) {
  const buckets = new Map();
  for (const ch of channels) {
    const grp = getChannelSortGroup(ch.kind);
    if (!buckets.has(grp)) buckets.set(grp, []);
    buckets.get(grp).push(ch);
  }
  const orderedGroups = [...buckets.keys()].sort((a, b) => a - b);
  return orderedGroups.flatMap((g) => buckets.get(g));
}

/**
 * Reorder a channel within its current container (keeping text/news/forum grouped above voice/stage).
 */
export function reorderChannelWithinContainer(tree, channelId, delta) {
  const reorderList = (list) => {
    const idx = list.findIndex((c) => c.id === channelId);
    if (idx === -1) return null;
    const ch = list[idx];
    if (!isChannelManageable(ch)) return null;
    const grp = getChannelSortGroup(ch.kind);
    const sameGroupIndices = list
      .map((item, i) => ({ item, i }))
      .filter(({ item }) => getChannelSortGroup(item.kind) === grp)
      .map(({ i }) => i);
    const posInGroup = sameGroupIndices.indexOf(idx);
    const targetPosInGroup = posInGroup + delta;
    if (targetPosInGroup < 0 || targetPosInGroup >= sameGroupIndices.length) {
      return null;
    }
    const swapIdx = sameGroupIndices[targetPosInGroup];
    const next = [...list];
    const [removed] = next.splice(idx, 1);
    next.splice(swapIdx, 0, removed);
    return sortChannelsPreservingGroupOrder(next);
  };

  const nextUncat = reorderList(tree.uncategorized);
  if (nextUncat) {
    return { ...tree, uncategorized: nextUncat };
  }

  let changed = false;
  const nextCategories = tree.categories.map((group) => {
    const updated = reorderList(group.channels);
    if (!updated) return group;
    changed = true;
    return { ...group, channels: updated };
  });
  return changed ? { ...tree, categories: nextCategories } : tree;
}

/**
 * Move a non-category channel to a different parent category (or `null` for Uncategorized),
 * optionally inserting before `beforeChannelId` if it shares the same sort group.
 */
export function moveChannelInTree(tree, channelId, targetCategoryId, beforeChannelId = null) {
  const normalizedTarget = targetCategoryId || null;
  let moving = null;

  const nextUncat = tree.uncategorized.filter((c) => {
    if (c.id === channelId) {
      moving = c;
      return false;
    }
    return true;
  });

  const nextCategories = tree.categories.map((group) => ({
    ...group,
    channels: group.channels.filter((c) => {
      if (c.id === channelId) {
        moving = c;
        return false;
      }
      return true;
    }),
  }));

  if (!moving || moving.kind === 'category' || !isChannelManageable(moving)) {
    return tree;
  }

  const targetCatObj = normalizedTarget
    ? nextCategories.find((g) => g.category.id === normalizedTarget)?.category || null
    : null;
  if (normalizedTarget && !targetCatObj) {
    return tree;
  }

  const updatedChannel = {
    ...moving,
    parent_id: normalizedTarget,
    parent_name: targetCatObj ? targetCatObj.name : null,
  };

  const insertIntoList = (list) => {
    const next = [...list];
    if (beforeChannelId) {
      const targetIdx = next.findIndex((c) => c.id === beforeChannelId);
      if (targetIdx !== -1) {
        next.splice(targetIdx, 0, updatedChannel);
        return sortChannelsPreservingGroupOrder(next);
      }
    }
    next.push(updatedChannel);
    return sortChannelsPreservingGroupOrder(next);
  };

  if (!normalizedTarget) {
    return {
      uncategorized: insertIntoList(nextUncat),
      categories: nextCategories,
    };
  }

  return {
    uncategorized: nextUncat,
    categories: nextCategories.map((group) =>
      group.category.id === normalizedTarget
        ? { ...group, channels: insertIntoList(group.channels) }
        : group
    ),
  };
}

function indexTree(tree) {
  const categories = new Map();
  const channels = new Map();

  (tree.categories || []).forEach((group, idx) => {
    const rawPos = Number(group.category.position);
    categories.set(group.category.id, {
      index: idx,
      serverPos: Number.isFinite(rawPos) ? rawPos : idx,
      channel: group.category,
    });
    const groupCounters = new Map();
    (group.channels || []).forEach((ch) => {
      const sg = getChannelSortGroup(ch.kind);
      const posInGroup = groupCounters.get(sg) || 0;
      groupCounters.set(sg, posInGroup + 1);
      const rawChPos = Number(ch.position);
      channels.set(ch.id, {
        parentId: group.category.id,
        sortGroup: sg,
        position: posInGroup,
        serverPos: Number.isFinite(rawChPos) ? rawChPos : posInGroup,
        channel: ch,
      });
    });
  });

  const uncatCounters = new Map();
  (tree.uncategorized || []).forEach((ch) => {
    const sg = getChannelSortGroup(ch.kind);
    const posInGroup = uncatCounters.get(sg) || 0;
    uncatCounters.set(sg, posInGroup + 1);
    const rawChPos = Number(ch.position);
    channels.set(ch.id, {
      parentId: null,
      sortGroup: sg,
      position: posInGroup,
      serverPos: Number.isFinite(rawChPos) ? rawChPos : posInGroup,
      channel: ch,
    });
  });

  return { categories, channels };
}

/**
 * Pure diff helper that compares the baseline server tree against the admin's draft tree
 * and emits the minimal `PUT /api/channels/positions` payload plus the list of channels
 * that changed parent category (for per-channel `lock_permissions` toggles).
 *
 * `[STUDIO-09]` Unmanageable channels/categories are NEVER emitted; their original server
 * position slots stay reserved/fixed, and unchanged manageable siblings are omitted.
 */
export function buildChannelPositionUpdates(originalTree, draftTree, syncOnMoveMap = {}) {
  const orig = indexTree(originalTree);

  const updates = [];
  const movedChannels = [];

  // 1. Check categories: reserve fixed slots for unmanageable categories, allocate sequential
  // slots for manageable categories, and omit unchanged entries.
  const draftCategories = draftTree.categories || [];
  const anyCategoryChanged = draftCategories.some((group, idx) => {
    const prev = orig.categories.get(group.category.id);
    return !prev || prev.index !== idx;
  });
  if (anyCategoryChanged) {
    const fixedCatSlots = new Set();
    draftCategories.forEach((group, idx) => {
      if (!isChannelManageable(group.category)) {
        const prev = orig.categories.get(group.category.id);
        fixedCatSlots.add(prev ? prev.serverPos : idx);
      }
    });
    let cursor = 0;
    draftCategories.forEach((group) => {
      if (!isChannelManageable(group.category)) return;
      while (fixedCatSlots.has(cursor)) {
        cursor += 1;
      }
      const assignedPos = cursor;
      cursor += 1;
      const prev = orig.categories.get(group.category.id);
      if (prev && prev.serverPos === assignedPos) {
        return;
      }
      updates.push({
        id: group.category.id,
        position: assignedPos,
      });
    });
  }

  // 2. Check channels container-by-container.
  const inspectContainer = (containerChannels, containerParentId) => {
    const byGroup = new Map();
    for (const ch of containerChannels) {
      const sg = getChannelSortGroup(ch.kind);
      if (!byGroup.has(sg)) byGroup.set(sg, []);
      byGroup.get(sg).push(ch);
    }

    for (const [, groupList] of byGroup.entries()) {
      const groupDirty = groupList.some((ch, idx) => {
        const prev = orig.channels.get(ch.id);
        return !prev || prev.parentId !== containerParentId || prev.position !== idx;
      });
      if (!groupDirty) continue;

      const fixedSlots = new Set();
      groupList.forEach((ch, idx) => {
        if (!isChannelManageable(ch)) {
          const prev = orig.channels.get(ch.id);
          fixedSlots.add(prev ? prev.serverPos : idx);
        }
      });

      let cursor = 0;
      groupList.forEach((ch) => {
        if (!isChannelManageable(ch)) return;
        while (fixedSlots.has(cursor)) {
          cursor += 1;
        }
        const assignedPos = cursor;
        cursor += 1;

        const prev = orig.channels.get(ch.id);
        const parentChanged = !prev || prev.parentId !== containerParentId;
        if (!parentChanged && prev && prev.serverPos === assignedPos) {
          return;
        }
        const patch = {
          id: ch.id,
          position: assignedPos,
        };
        if (parentChanged) {
          patch.parent_id = containerParentId;
          movedChannels.push({
            id: ch.id,
            name: ch.name,
            kind: ch.kind,
            previousParentId: prev ? prev.parentId : null,
            newParentId: containerParentId,
            newParentName: ch.parent_name || null,
            isLocked: Boolean(ch.lock_status),
          });
          if (containerParentId && syncOnMoveMap[ch.id] && !ch.lock_status) {
            patch.lock_permissions = true;
          }
        }
        updates.push(patch);
      });
    }
  };

  inspectContainer(draftTree.uncategorized || [], null);
  for (const group of draftCategories) {
    inspectContainer(group.channels || [], group.category.id);
  }

  return {
    updates,
    movedChannels,
    hasChanges: updates.length > 0,
  };
}
