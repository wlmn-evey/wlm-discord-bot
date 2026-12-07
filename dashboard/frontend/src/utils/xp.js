export function xpSourceBadge(source) {
  switch (source) {
    case 'message':
      return { label: 'Message', classes: 'bg-accent-soft text-accent-ink border-accent-border' };
    case 'voice':
      return { label: 'Voice', classes: 'bg-sage-bg text-sage-ink border-sage-border' };
    case 'reaction':
      return { label: 'Reaction', classes: 'bg-ochre-bg text-ochre-ink border-ochre-border' };
    case 'admin_award':
      return { label: 'Admin', classes: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border' };
    case 'system':
      return { label: 'System', classes: 'bg-sky-bg text-sky-ink border-sky-border' };
    case 'reset':
      return { label: 'Reset', classes: 'bg-clay-bg text-clay-ink border-clay-border' };
    default:
      return { label: source || 'Unknown', classes: 'bg-inset text-ink-secondary border-line' };
  }
}
