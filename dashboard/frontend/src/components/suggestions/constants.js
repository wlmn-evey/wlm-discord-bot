export const SUGGESTION_CATEGORIES = [
  { value: 'general', label: 'General Server' },
  { value: 'events', label: 'Events & Activities' },
  { value: 'channels', label: 'Channels & Roles' },
  { value: 'bot', label: 'Bot & Features' },
  { value: 'rules', label: 'Community & Rules' },
  { value: 'other', label: 'Other' },
];

export const PUBLIC_STATUS_OPTIONS = [
  { value: 'open', label: 'Open' },
  { value: 'under_review', label: 'Under Review' },
  { value: 'planned', label: 'Planned' },
  { value: 'implemented', label: 'Implemented' },
  { value: 'declined', label: 'Declined' },
];

export function categoryLabel(val) {
  return SUGGESTION_CATEGORIES.find((c) => c.value === val)?.label || 'General Server';
}
