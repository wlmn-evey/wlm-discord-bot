export function xpSourceBadge(source) {
  switch (source) {
    case 'message':
      return { label: 'Message', classes: 'bg-indigo-900/50 text-indigo-200 border-indigo-700/70' };
    case 'voice':
      return { label: 'Voice', classes: 'bg-emerald-900/50 text-emerald-200 border-emerald-700/70' };
    case 'reaction':
      return { label: 'Reaction', classes: 'bg-amber-900/50 text-amber-200 border-amber-700/70' };
    case 'admin_award':
      return { label: 'Admin', classes: 'bg-purple-900/50 text-purple-200 border-purple-700/70' };
    case 'system':
      return { label: 'System', classes: 'bg-sky-900/50 text-sky-200 border-sky-700/70' };
    case 'reset':
      return { label: 'Reset', classes: 'bg-rose-900/50 text-rose-200 border-rose-700/70' };
    default:
      return { label: source || 'Unknown', classes: 'bg-gray-800 text-gray-300 border-gray-700' };
  }
}
