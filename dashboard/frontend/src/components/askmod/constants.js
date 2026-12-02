export const ASK_MOD_TOPICS = [
  { value: 'question', label: 'General Question' },
  { value: 'rule_clarification', label: 'Rule Clarification' },
  { value: 'role_access', label: 'Role or Channel Access' },
  { value: 'concern', label: 'Private Concern' },
  { value: 'other', label: 'Other' },
];

export function topicLabel(val) {
  return ASK_MOD_TOPICS.find((t) => t.value === val)?.label || 'General Question';
}
